mod highlight;
mod keys;
mod settings;
mod sidebar;
mod toast;
#[cfg(test)]
mod ui_tests;

use bevy::prelude::*;
use bevy::winit::WinitSettings;
use bevy_egui::{EguiContexts, EguiPlugin, EguiPrimaryContextPass, egui};
use differ::{
    actions, cli,
    git::{self, Comparison, FileDiff, LineKind},
    labels, overview, patch, projects, view, worddiff,
};
use settings::Settings;
use sidebar::Tree;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    sync::{Arc, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

struct Prepared {
    diff: FileDiff,
    layouts: [Vec<view::DisplayRow>; 4],
    /// Displayed width in characters of every diff line, for soft wrapping.
    line_widths: Vec<usize>,
    /// Lines usable as `@@ … @@ fn name` context on gap rows.
    functions: Vec<usize>,
    /// Digits of the largest line number, to size the line-number gutter.
    number_digits: usize,
    decorations: OnceLock<Decorations>,
    decorating: AtomicBool,
}

/// Word-level emphasis and syntax colors; computed once per prepared file,
/// off the UI thread.
struct Decorations {
    emphasis: worddiff::Emphasis,
    syntax: highlight::LineSpans,
}

/// Files with less text than this are decorated synchronously by the worker
/// (tens of milliseconds), so they appear highlighted immediately; larger
/// ones are decorated on a separate thread after the plain diff is shown.
const SYNC_DECORATE_BYTES: usize = 8 * 1024;

impl Prepared {
    fn new(diff: FileDiff) -> Self {
        let layouts =
            std::array::from_fn(|i| view::display_rows(&diff.rows, i & 1 != 0, i & 2 != 0));
        let line_widths: Vec<usize> = diff
            .rows
            .iter()
            .map(|r| view::display_width(&r.text))
            .collect();
        let functions = view::function_lines(&diff.rows);
        let number_digits = view::line_number_digits(&diff.rows);
        Self {
            diff,
            layouts,
            line_widths,
            functions,
            number_digits,
            decorations: OnceLock::new(),
            decorating: AtomicBool::new(false),
        }
    }

    fn text_bytes(&self) -> usize {
        self.diff.rows.iter().map(|row| row.text.len() + 1).sum()
    }

    fn compute_decorations(&self, path: &std::path::Path, cancelled: &dyn Fn() -> bool) {
        let syntax = highlight::highlight_until(path, &self.diff.rows, cancelled);
        if cancelled() {
            return;
        }
        let _ = self.decorations.set(Decorations {
            emphasis: worddiff::emphasis(&self.diff.rows),
            syntax,
        });
    }

    /// Decorate on the calling thread unless that is already under way.
    fn decorate(&self, path: &std::path::Path) {
        if !self.decorating.swap(true, Ordering::Relaxed) {
            self.compute_decorations(path, &|| false);
        }
    }

    /// Decorate on a background thread unless that is already under way. The
    /// work stops early once nothing else holds this file.
    fn decorate_in_background(self: &Arc<Self>, path: &std::path::Path) {
        if self.decorating.swap(true, Ordering::Relaxed) {
            return;
        }
        let prepared = self.clone();
        let path = path.to_owned();
        thread::spawn(move || {
            let abandoned = || Arc::strong_count(&prepared) <= 1;
            prepared.compute_decorations(&path, &abandoned);
        });
    }
}

/// Changes-mode layouts with some collapsed lines revealed, for one file.
struct Expansion {
    prepared: std::sync::Weak<Prepared>,
    revealed: Vec<std::ops::Range<usize>>,
    /// Inline and side-by-side layouts.
    layouts: [Arc<Vec<view::DisplayRow>>; 2],
}

/// Soft-wrap geometry for code text.
#[derive(Clone, Copy)]
struct Wrap {
    max_width: f32,
    line_height: f32,
}

#[derive(Clone)]
struct History {
    branches: git::Branches,
    source: String,
    commits: Vec<git::CommitSummary>,
    has_more: bool,
}

type FileKey = (std::path::PathBuf, bool);

fn file_key(file: &git::ChangedFile) -> FileKey {
    (file.path.clone(), file.staged)
}
fn file_id(c: &Comparison, index: usize) -> egui::Id {
    egui::Id::new((&c.repo, file_key(&c.files[index])))
}
fn find_file(c: &Comparison, key: &FileKey) -> Option<usize> {
    c.files
        .iter()
        .position(|file| file_key(file) == *key)
        .or_else(|| c.files.iter().position(|file| file.path == key.0))
}
fn read_history(
    repo: &std::path::Path,
    source: Option<String>,
    limit: usize,
) -> Result<History, String> {
    let branches = git::branches(repo)?;
    let source = source.unwrap_or_else(|| {
        branches
            .current
            .as_ref()
            .filter(|name| branches.local.contains(name))
            .map(|name| format!("refs/heads/{name}"))
            .unwrap_or_else(|| "HEAD".into())
    });
    let mut commits = git::commit_history(repo, &source, 0, limit + 1)?;
    let has_more = commits.len() > limit;
    commits.truncate(limit);
    Ok(History {
        branches,
        source,
        commits,
        has_more,
    })
}

struct RefreshRequest {
    generation: u64,
    comparison: Arc<Comparison>,
    target: git::Target,
    selected: Option<FileKey>,
    follow: Option<FileKey>,
    source: Option<String>,
    limit: usize,
    refs: Option<Vec<u8>>,
    load: git::LoadOptions,
}
struct RefreshResult {
    comparison: Arc<Comparison>,
    selected: Option<(usize, Arc<Prepared>)>,
    refs: Vec<u8>,
    history: Option<Result<History, String>>,
    branches_on_history_error: Option<git::Branches>,
}
fn refresh(request: &RefreshRequest) -> Result<RefreshResult, String> {
    let repo = &request.comparison.repo;
    let refs = git::refs_snapshot(repo)?;
    let history = (request.refs.as_ref() != Some(&refs))
        .then(|| read_history(repo, request.source.clone(), request.limit));
    let branches_on_history_error = if history.as_ref().is_some_and(Result::is_err) {
        Some(git::branches(repo)?)
    } else {
        None
    };
    let comparison = if matches!(request.target, git::Target::Commit(_)) {
        request.comparison.clone()
    } else {
        Arc::new(git::compare(repo, request.target.clone())?)
    };
    let selected = request
        .follow
        .as_ref()
        .or(request.selected.as_ref())
        .and_then(|key| find_file(&comparison, key))
        .map(|index| {
            git::load_file_with(&comparison, index, request.load)
                .map(|diff| (index, Arc::new(Prepared::new(diff))))
        })
        .transpose()?;
    Ok(RefreshResult {
        comparison,
        selected,
        refs,
        history,
        branches_on_history_error,
    })
}

enum Event {
    Refreshed(u64, Option<FileKey>, Result<RefreshResult, String>),
    Staging(u64, git::ChangedFile, Result<(), String>),
    /// A change block was staged or unstaged; the file entry to follow.
    HunkStaging(u64, FileKey, Result<(), String>),
    Comparison(u64, git::Target, Result<Arc<Comparison>, String>),
    History(u64, Result<History, String>),
    File(u64, usize, Result<Arc<Prepared>, String>),
}

enum Request {
    Refresh(RefreshRequest),
    ToggleStaging(u64, std::path::PathBuf, Vec<git::ChangedFile>),
    /// Stage or unstage one change block (diff line range) of a file.
    StageHunk(
        u64,
        Arc<Comparison>,
        usize,
        Arc<Prepared>,
        std::ops::Range<usize>,
    ),
    File(u64, usize, Arc<Comparison>, git::LoadOptions),
    Reload {
        generation: u64,
        repo: std::path::PathBuf,
        target: git::Target,
        source: Option<String>,
        limit: usize,
        select_tip: bool,
    },
}

struct Viewer {
    events: mpsc::Receiver<Event>,
    requests: mpsc::Sender<Request>,
    repo_input: String,
    repo: std::path::PathBuf,
    generation: u64,
    target: git::Target,
    history: Option<History>,
    history_error: Option<String>,
    history_limit: usize,
    branch_filter: String,
    commit_filter: String,
    file_filter: String,
    loading: bool,
    refresh_pending: bool,
    refresh_error: Option<String>,
    next_refresh: Instant,
    was_focused: bool,
    history_source: Option<String>,
    refs: Option<Vec<u8>>,
    latest_generation: Arc<AtomicU64>,
    comparison: Option<Arc<Comparison>>,
    tree: Tree,
    staged_tree: Tree,
    staging_pending: bool,
    staging_error: Option<String>,
    follow_file: Option<(std::path::PathBuf, bool)>,
    error: Option<String>,
    selected: Option<usize>,
    cache: HashMap<usize, Result<Arc<Prepared>, String>>,
    requested: std::collections::HashSet<usize>,
    settings: Settings,
    sidebar_resize: Option<f32>,
    scroll_offsets: HashMap<(egui::Id, bool, bool), f32>,
    pending_scroll: Option<((egui::Id, bool, bool), f32)>,
    show_shortcuts: bool,
    change_jump: Option<bool>,
    change_cursor: Option<((egui::Id, bool, bool), usize)>,
    /// `h` was pressed: stage or unstage the current change block.
    hunk_key: bool,
    advance_to: Option<FileKey>,
    toasts: toast::Toasts,
    /// OS theme reported by the window system (`Some(true)` = light).
    system_light: Option<bool>,
    /// Collapsed context the user revealed in Changes mode, per file.
    expansions: HashMap<egui::Id, Expansion>,
    /// Cumulative visual-line offsets of the wrapped layout last shown.
    wrap_cache: Option<(WrapKey, Arc<Vec<usize>>)>,
    /// Widest line (in characters) of the layout last shown, keyed by the
    /// prepared file and the layout's storage and length.
    row_width_cache: Option<((usize, usize, usize), usize)>,
    /// Widget id of the toolbar's revision picker, so the empty state can
    /// open it.
    revision_picker: Option<egui::Id>,
    /// Top row of the code view last frame, to keep it in place when
    /// wrapping, zoom, or the wrap width changes the row geometry.
    code_anchor: Option<CodeAnchor>,
}

/// Identifies one wrapped layout: file, layout storage, row count, and
/// characters per visual line.
type WrapKey = (egui::Id, usize, usize, usize);

#[derive(Clone, Copy, PartialEq)]
struct CodeAnchor {
    key: (egui::Id, bool, bool),
    wrap: bool,
    zoom: f32,
    chars_per_line: usize,
    row: usize,
}

impl Viewer {
    fn load_options(&self) -> git::LoadOptions {
        git::LoadOptions {
            ignore_whitespace: self.settings.ignore_whitespace,
        }
    }

    /// Discard loaded file diffs, e.g. after a diff option changed, and load
    /// the selected file again.
    fn reload_files(&mut self) {
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.refresh_pending = false;
        self.cache.clear();
        self.requested.clear();
        self.expansions.clear();
    }

    /// Reveal collapsed diff lines of one file in Changes mode.
    fn reveal_lines(
        &mut self,
        file: egui::Id,
        prepared: &Arc<Prepared>,
        lines: std::ops::Range<usize>,
    ) {
        let current = Arc::downgrade(prepared);
        let entry = self.expansions.entry(file).or_insert_with(|| Expansion {
            prepared: current.clone(),
            revealed: Vec::new(),
            layouts: [Arc::default(), Arc::default()],
        });
        if !entry.prepared.ptr_eq(&current) {
            entry.prepared = current;
            entry.revealed.clear();
        }
        view::reveal(&mut entry.revealed, lines);
        entry.layouts = [false, true].map(|split| {
            Arc::new(view::display_rows_revealed(
                &prepared.diff.rows,
                split,
                false,
                &entry.revealed,
            ))
        });
    }

    /// The Changes-mode layout including revealed lines, if any.
    fn expanded_layout(
        &self,
        file: egui::Id,
        prepared: &Arc<Prepared>,
        split: bool,
    ) -> Option<Arc<Vec<view::DisplayRow>>> {
        let expansion = self.expansions.get(&file)?;
        expansion
            .prepared
            .ptr_eq(&Arc::downgrade(prepared))
            .then(|| expansion.layouts[usize::from(split)].clone())
    }

    fn start(options: cli::Options, settings: Settings) -> Self {
        let repo = startup_repo(options.repo, &options.target, settings.last_repo.as_deref());
        let (events_tx, events) = mpsc::channel();
        let (requests, requests_rx) = mpsc::channel();
        let repo_input = project_path_for_input(&repo);
        let latest_generation = Arc::new(AtomicU64::new(0));
        let worker_generation = latest_generation.clone();
        thread::spawn(move || {
            while let Ok(request) = requests_rx.recv() {
                match request {
                    Request::Refresh(request) => {
                        if worker_generation.load(Ordering::Relaxed) != request.generation {
                            continue;
                        }
                        let result = refresh(&request);
                        let _ = events_tx.send(Event::Refreshed(
                            request.generation,
                            request.selected,
                            result,
                        ));
                    }
                    Request::ToggleStaging(generation, repo, files) => {
                        let result = git::toggle_staging_files(&repo, &files);
                        if let Some(file) = files.into_iter().next() {
                            let _ = events_tx.send(Event::Staging(generation, file, result));
                        }
                    }
                    Request::StageHunk(generation, comparison, index, prepared, block) => {
                        let result =
                            git::stage_change_block(&comparison, index, &prepared.diff.rows, block);
                        let file = file_key(&comparison.files[index]);
                        let _ = events_tx.send(Event::HunkStaging(generation, file, result));
                    }
                    Request::Reload {
                        generation,
                        repo,
                        mut target,
                        source,
                        limit,
                        select_tip,
                    } => {
                        let history = read_history(&repo, source, limit);
                        if select_tip {
                            target = history
                                .as_ref()
                                .ok()
                                .and_then(|h| h.commits.first())
                                .map(|c| git::Target::Commit(c.id.clone()))
                                .unwrap_or(git::Target::Worktree);
                        }
                        let result = if select_tip && history.is_err() {
                            Err(history.as_ref().err().unwrap().clone())
                        } else {
                            git::compare(&repo, target.clone()).map(Arc::new)
                        };
                        let _ = events_tx.send(Event::History(generation, history));
                        if events_tx
                            .send(Event::Comparison(generation, target, result))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Request::File(generation, index, comparison, options) => {
                        if worker_generation.load(Ordering::Relaxed) != generation {
                            continue;
                        }
                        let result = git::load_file_with(&comparison, index, options)
                            .map(Prepared::new)
                            .map(|prepared| {
                                if prepared.text_bytes() <= SYNC_DECORATE_BYTES {
                                    prepared.decorate(&comparison.files[index].path);
                                }
                                Arc::new(prepared)
                            });
                        if events_tx
                            .send(Event::File(generation, index, result))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        let source = match &options.target {
            git::Target::Branch(name) => Some(if name.starts_with("refs/") {
                name.clone()
            } else {
                format!("refs/heads/{name}")
            }),
            _ => None,
        };
        let _ = requests.send(Request::Reload {
            generation: 0,
            repo: repo.clone(),
            target: options.target.clone(),
            source: source.clone(),
            limit: 100,
            select_tip: false,
        });
        Self {
            events,
            requests,
            repo_input,
            repo,
            generation: 0,
            target: options.target,
            history: None,
            history_error: None,
            history_limit: 100,
            branch_filter: String::new(),
            commit_filter: String::new(),
            file_filter: String::new(),
            loading: true,
            refresh_pending: false,
            refresh_error: None,
            next_refresh: Instant::now(),
            was_focused: false,
            history_source: source,
            refs: None,
            latest_generation,
            comparison: None,
            tree: Tree::default(),
            staged_tree: Tree::default(),
            staging_pending: false,
            staging_error: None,
            follow_file: None,
            error: None,
            selected: None,
            cache: HashMap::new(),
            requested: Default::default(),
            settings,
            sidebar_resize: None,
            scroll_offsets: HashMap::new(),
            pending_scroll: None,
            show_shortcuts: false,
            change_jump: None,
            change_cursor: None,
            hunk_key: false,
            advance_to: None,
            toasts: toast::Toasts::default(),
            system_light: None,
            expansions: HashMap::new(),
            wrap_cache: None,
            row_width_cache: None,
            revision_picker: None,
            code_anchor: None,
        }
    }

    /// Whether the light palette is active, resolving `Theme::System`.
    fn is_light(&self, ctx: &egui::Context) -> bool {
        let system = ctx
            .system_theme()
            .map(|theme| theme == egui::Theme::Light)
            .or(self.system_light);
        self.settings.theme.is_light(system)
    }

    /// Reload immediately, keeping the current view when one is loaded.
    fn reload_now(&mut self) {
        if self.comparison.is_some() {
            self.refs = None;
            self.start_refresh(Instant::now());
        } else {
            let source = self.history_source.clone();
            self.reload(source, false);
        }
    }

    /// Plain-language description of the current comparison.
    fn comparison_line(&self) -> Option<String> {
        self.describe_comparison(labels::comparison_line)
    }

    /// Short form of [`Self::comparison_line`] for narrow toolbars.
    fn comparison_line_short(&self) -> Option<String> {
        self.describe_comparison(labels::comparison_line_short)
    }

    fn describe_comparison(
        &self,
        describe: fn(&git::Target, &Comparison, labels::RevisionInfo) -> String,
    ) -> Option<String> {
        let c = self.comparison.as_ref()?;
        let history = self.history.as_ref();
        let current_branch = history.and_then(|h| h.branches.current.as_deref());
        // The loaded history starts at HEAD only when it follows the checkout.
        let head = history
            .filter(|h| {
                h.source == "HEAD"
                    || current_branch.is_some_and(|b| h.source == format!("refs/heads/{b}"))
            })
            .and_then(|h| h.commits.first())
            .map(|commit| commit.id.as_str());
        let subject = history
            .and_then(|h| h.commits.iter().find(|commit| commit.id == c.new))
            .map(|commit| commit.subject.as_str());
        Some(describe(
            &self.target,
            c,
            labels::RevisionInfo {
                current_branch,
                head,
                subject,
            },
        ))
    }
    fn reload(&mut self, source: Option<String>, select_tip: bool) {
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.refresh_pending = false;
        self.refresh_error = None;
        self.refs = None;
        self.next_refresh = Instant::now() + Duration::from_secs(1);
        self.loading = true;
        self.comparison = None;
        self.tree = Tree::default();
        self.staged_tree = Tree::default();
        self.follow_file = None;
        self.selected = None;
        self.cache.clear();
        self.requested.clear();
        self.scroll_offsets.clear();
        self.pending_scroll = None;
        self.change_cursor = None;
        self.advance_to = None;
        self.expansions.clear();
        self.error = None;
        self.staging_error = None;
        self.history_error = None;
        let _ = self.requests.send(Request::Reload {
            generation: self.generation,
            repo: self.repo.clone(),
            target: self.target.clone(),
            source,
            limit: self.history_limit,
            select_tip,
        });
    }

    fn staging_in_progress(&self) -> bool {
        self.staging_pending || self.follow_file.is_some()
    }

    fn toggle_staging(&mut self, indices: &[usize]) {
        if self.staging_in_progress() || self.refresh_error.is_some() {
            return;
        }
        let Some(comparison) = &self.comparison else {
            return;
        };
        if !comparison.working_tree {
            return;
        }
        let Some(mut files) = indices
            .iter()
            .map(|&index| comparison.files.get(index).cloned())
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if files.is_empty() || files.iter().any(|file| file.status == "U") {
            return;
        }
        let advance_to = self
            .selected
            .and_then(|selected| keys::advance_target(comparison, selected, indices));
        if let Some(selected) = self.selected.and_then(|index| comparison.files.get(index)) {
            if let Some(position) = files
                .iter()
                .position(|file| file.path == selected.path && file.staged == selected.staged)
            {
                files.swap(0, position);
            }
        }
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.refresh_pending = false;
        self.requested.clear();
        self.staging_error = None;
        match self.requests.send(Request::ToggleStaging(
            self.generation,
            comparison.repo.clone(),
            files,
        )) {
            Ok(()) => {
                self.staging_pending = true;
                self.advance_to = advance_to;
            }
            Err(_) => self.staging_error = Some("Repository worker is unavailable".into()),
        }
    }

    /// Why change blocks of `file` cannot be staged one by one right now.
    fn hunk_unavailable(&self, file: &git::ChangedFile) -> Option<&'static str> {
        if let Some(reason) = git::hunk_staging_unavailable(file) {
            Some(reason)
        } else if self.settings.ignore_whitespace {
            Some("Turn off Ignore whitespace to stage individual hunks")
        } else if self.staging_in_progress() {
            Some("Updating staging area…")
        } else if self.refresh_error.is_some() {
            Some("Reload the repository before staging")
        } else {
            None
        }
    }

    /// Stage (unstaged entry) or unstage (staged entry) the change block
    /// `block` of `prepared`'s diff lines. The view stays on the same entry.
    fn stage_hunk(
        &mut self,
        index: usize,
        prepared: &Arc<Prepared>,
        block: std::ops::Range<usize>,
    ) {
        let Some(comparison) = self.comparison.clone() else {
            return;
        };
        let Some(file) = comparison
            .files
            .get(index)
            .filter(|_| comparison.working_tree)
        else {
            return;
        };
        if let Some(reason) = self.hunk_unavailable(file) {
            self.toasts.info(reason);
            return;
        }
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.refresh_pending = false;
        self.requested.clear();
        self.staging_error = None;
        match self.requests.send(Request::StageHunk(
            self.generation,
            comparison,
            index,
            prepared.clone(),
            block,
        )) {
            Ok(()) => self.staging_pending = true,
            Err(_) => self.staging_error = Some("Repository worker is unavailable".into()),
        }
    }

    fn selected_key(&self) -> Option<FileKey> {
        self.comparison
            .as_ref()
            .and_then(|c| self.selected.and_then(|i| c.files.get(i)))
            .map(file_key)
    }

    fn schedule_refresh(&mut self, focused: bool, now: Instant) {
        if focused && !self.was_focused {
            self.next_refresh = now;
        }
        self.was_focused = focused;
        if focused && now >= self.next_refresh {
            self.start_refresh(now);
        }
    }

    fn start_refresh(&mut self, now: Instant) {
        if self.loading || self.staging_pending || self.refresh_pending {
            return;
        }
        self.next_refresh = now + Duration::from_secs(1);
        let Some(comparison) = self.comparison.clone() else {
            return;
        };
        let request = RefreshRequest {
            generation: self.generation,
            comparison,
            target: self.target.clone(),
            selected: self.selected_key(),
            follow: self.follow_file.clone(),
            source: self.history_source.clone(),
            limit: self.history_limit,
            refs: self.refs.clone(),
            load: self.load_options(),
        };
        if self.requests.send(Request::Refresh(request)).is_ok() {
            self.refresh_pending = true;
        } else {
            self.follow_file = None;
            self.refresh_error = Some("Repository worker is unavailable".into());
        }
    }

    fn accept_refresh(
        &mut self,
        generation: u64,
        selected: Option<FileKey>,
        result: Result<RefreshResult, String>,
    ) {
        if generation != self.generation {
            return;
        }
        self.refresh_pending = false;
        self.follow_file = None;
        self.next_refresh = Instant::now() + Duration::from_secs(1);
        let advance_to = self.advance_to.take();
        if selected != self.selected_key() {
            return;
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.refresh_error = Some(error);
                return;
            }
        };
        self.refresh_error = None;
        if let Some(history) = result.history {
            match history {
                Ok(history) => {
                    self.history = Some(history);
                    self.history_error = None;
                    self.refs = Some(result.refs);
                }
                Err(error) => {
                    self.history_error = Some(error);
                    self.refs = None;
                    if let (Some(history), Some(branches)) =
                        (&mut self.history, result.branches_on_history_error)
                    {
                        history.branches = branches;
                        history.commits.clear();
                        history.has_more = false;
                    }
                }
            }
        } else {
            self.refs = Some(result.refs);
        }
        let c = result.comparison;
        let changed = self.comparison.as_deref() != Some(c.as_ref());
        if changed {
            self.tree = Tree::new(&c, false);
            self.staged_tree = Tree::new(&c, true);
        }
        let old_cache = self.selected.and_then(|i| self.cache.get(&i)).cloned();
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.requested.clear();
        if c.working_tree || changed {
            self.cache.clear();
        }
        self.selected = result.selected.as_ref().map(|(index, _)| *index);
        if let Some((index, prepared)) = result.selected {
            let prepared = match old_cache {
                Some(Ok(old)) if old.diff == prepared.diff => old,
                _ => prepared,
            };
            self.cache.insert(index, Ok(prepared));
            self.requested.insert(index);
            let key = (file_id(&c, index), self.settings.split, self.settings.full);
            // Follow the same path when external staging moves it between sections.
            let offset = self.scroll_offsets.get(&key).copied().or_else(|| {
                let old = self.comparison.as_ref()?;
                let old_index = selected.as_ref().and_then(|key| find_file(old, key))?;
                self.scroll_offsets
                    .get(&(
                        file_id(old, old_index),
                        self.settings.split,
                        self.settings.full,
                    ))
                    .copied()
            });
            if let Some(offset) = offset {
                self.pending_scroll = Some((key, offset));
            }
        }
        // After staging, step to the next file of the section it left.
        if let Some(index) =
            advance_to.and_then(|key| c.files.iter().position(|file| file_key(file) == key))
        {
            self.selected = Some(index);
            self.pending_scroll = None;
        }
        if self.selected.is_none() {
            self.selected = keys::file_order(&c).first().copied();
        }
        self.comparison = Some(c);
    }

    fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.accept(event);
        }
        if let Some(index) = self.selected {
            if self.requested.insert(index) {
                if let Some(c) = &self.comparison {
                    let _ = self.requests.send(Request::File(
                        self.generation,
                        index,
                        c.clone(),
                        self.load_options(),
                    ));
                }
            }
        }
    }

    fn accept(&mut self, event: Event) {
        match event {
            Event::Refreshed(generation, selected, result) => {
                self.accept_refresh(generation, selected, result)
            }
            Event::Staging(generation, file, result) => {
                self.staging_pending = false;
                if generation == self.generation {
                    match result {
                        Ok(()) => {
                            self.follow_file = Some((file.path, !file.staged));
                            self.start_refresh(Instant::now());
                        }
                        Err(error) => {
                            self.advance_to = None;
                            self.staging_error = Some(error);
                        }
                    }
                }
            }
            Event::HunkStaging(generation, file, result) => {
                self.staging_pending = false;
                if generation == self.generation {
                    match result {
                        Ok(()) => {
                            self.follow_file = Some(file);
                            self.start_refresh(Instant::now());
                        }
                        Err(error) => self.staging_error = Some(error),
                    }
                }
            }
            Event::History(generation, result) if generation == self.generation => match result {
                Ok(history) => self.history = Some(history),
                Err(error) => {
                    self.history = None;
                    self.history_error = Some(error);
                }
            },
            Event::Comparison(generation, target, result) if generation == self.generation => {
                self.loading = false;
                self.target = target;
                match result {
                    Ok(c) => {
                        if matches!(self.target, git::Target::Commit(_)) {
                            self.target = git::Target::Commit(c.new.clone());
                        }
                        self.tree = Tree::new(&c, false);
                        self.staged_tree = Tree::new(&c, true);
                        self.selected = keys::file_order(&c).first().copied();
                        self.settings.remember_project(&c.repo);
                        self.comparison = Some(c);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::File(generation, index, result) if generation == self.generation => {
                self.cache.insert(index, result);
            }
            _ => {}
        }
    }
}

const CODE_ROW_HEIGHT: f32 = 16.0;
const SPLIT_COLUMN_GAP: f32 = 12.0;
const SIDEBAR_DIVIDER_WIDTH: f32 = 10.0;

fn status_color(status: char, dark: bool) -> egui::Color32 {
    let (r, g, b) = match (status, dark) {
        ('A' | '?', true) => (135, 218, 165),
        ('A' | '?', false) => (35, 105, 58),
        ('D' | 'U', true) => (244, 150, 152),
        ('D' | 'U', false) => (155, 45, 55),
        ('R', true) => (140, 180, 245),
        ('R', false) => (44, 89, 158),
        (_, true) => (222, 189, 120),
        (_, false) => (126, 86, 22),
    };
    egui::Color32::from_rgb(r, g, b)
}

fn viewer_visuals(light: bool) -> egui::Visuals {
    use egui::Color32 as Color;
    let (panel, canvas, edge, hover, pressed, ink, muted, selection, accent) = if light {
        (
            Color::from_rgb(240, 238, 242),
            Color::from_rgb(252, 251, 253),
            Color::from_rgb(219, 215, 223),
            Color::from_rgb(230, 225, 235),
            Color::from_rgb(222, 213, 235),
            Color::from_rgb(40, 35, 46),
            Color::from_rgb(104, 94, 113),
            Color::from_rgb(233, 223, 249),
            Color::from_rgb(112, 65, 174),
        )
    } else {
        (
            Color::from_rgb(30, 29, 33),
            Color::from_rgb(36, 35, 39),
            Color::from_rgb(56, 53, 61),
            Color::from_rgb(46, 43, 51),
            Color::from_rgb(61, 51, 74),
            Color::from_rgb(230, 226, 234),
            Color::from_rgb(167, 159, 176),
            Color::from_rgb(60, 48, 77),
            Color::from_rgb(188, 151, 252),
        )
    };
    let mut visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = panel;
    visuals.window_fill = panel;
    visuals.extreme_bg_color = canvas;
    visuals.faint_bg_color = canvas;
    visuals.window_stroke = egui::Stroke::new(1.0, edge);
    visuals.window_corner_radius = 6.into();
    visuals.selection.bg_fill = selection;
    visuals.selection.stroke = egui::Stroke::new(1.0, accent);
    visuals.hyperlink_color = accent;
    visuals.error_fg_color = status_color('D', !light);
    for (widget, fill, fg, border) in [
        (&mut visuals.widgets.noninteractive, panel, ink, edge),
        (&mut visuals.widgets.inactive, panel, ink, edge),
        (&mut visuals.widgets.hovered, hover, ink, edge),
        (&mut visuals.widgets.active, pressed, ink, accent),
        (&mut visuals.widgets.open, hover, ink, accent),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = egui::Stroke::new(1.0, border);
        widget.fg_stroke.color = fg;
        widget.corner_radius = 5.into();
        widget.expansion = 0.0;
    }
    visuals.widgets.inactive.weak_bg_fill = Color::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    visuals.weak_text_color = Some(muted);
    visuals
}

fn scrollbar_style(reserved: bool) -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        floating: !reserved,
        bar_width: if reserved { 7.0 } else { 9.0 },
        floating_width: 4.0,
        handle_min_length: 28.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        foreground_color: !reserved,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: 0.22,
        active_handle_opacity: 0.38,
        interact_handle_opacity: 0.68,
        ..egui::style::ScrollStyle::floating()
    }
}

fn style_reserved_scrollbar(ui: &mut egui::Ui) {
    let thumb = ui.visuals().weak_text_color();
    let accent = ui.visuals().selection.stroke.color;
    ui.spacing_mut().scroll = scrollbar_style(true);
    let visuals = &mut ui.style_mut().visuals;
    visuals.extreme_bg_color = egui::Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_fill = thumb.gamma_multiply(0.55);
    visuals.widgets.hovered.bg_fill = thumb.gamma_multiply(0.8);
    visuals.widgets.active.bg_fill = accent;
}

fn pane_frame(ctx: &egui::Context, outer_margin: egui::Margin) -> egui::Frame {
    let style = ctx.style();
    egui::Frame::new()
        .fill(style.visuals.panel_fill)
        .stroke(style.visuals.window_stroke)
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .outer_margin(outer_margin)
}

fn startup_repo(
    explicit: Option<std::path::PathBuf>,
    target: &git::Target,
    last_repo: Option<&std::path::Path>,
) -> std::path::PathBuf {
    if let Some(repo) = explicit {
        return repo;
    }
    if matches!(target, git::Target::Worktree) {
        if let Some(repo) = last_repo.and_then(|path| git::normalize_repo(path).ok()) {
            return repo;
        }
    }
    ".".into()
}

#[derive(Resource)]
struct SettingsStore {
    path: Option<std::path::PathBuf>,
    last_attempted: Settings,
}

impl SettingsStore {
    fn load() -> Self {
        let path = settings::config_path();
        let last_attempted = path.as_deref().map_or_else(Settings::default, |path| {
            Settings::load(path).unwrap_or_else(|error| {
                eprintln!("Could not read Differ settings: {error}");
                Settings::default()
            })
        });
        Self {
            path,
            last_attempted,
        }
    }

    fn save_changes(&mut self, settings: &Settings) {
        if self.last_attempted == *settings {
            return;
        }
        self.last_attempted = settings.clone();
        if let Some(path) = &self.path {
            if let Err(error) = settings.save(path) {
                eprintln!("Could not save Differ settings: {error}");
            }
        }
    }
}

fn main() {
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{}", cli::HELP);
            return;
        }
        Err(error) => {
            eprintln!("{error}\n\n{}", cli::HELP);
            std::process::exit(2);
        }
    };
    let store = SettingsStore::load();
    let viewer = Viewer::start(options, store.last_attempted.clone());
    App::new()
        .insert_non_send_resource(viewer)
        .insert_resource(store)
        .insert_resource(WinitSettings::desktop_app())
        .add_plugins(
            DefaultPlugins
                .set(bevy::log::LogPlugin {
                    filter: "off".into(),
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Differ".into(),
                        resolution: (1280, 800).into(),
                        ..default()
                    }),
                    ..default()
                }),
        )
        .add_plugins(EguiPlugin::default())
        .add_systems(Startup, |mut commands: Commands| {
            commands.spawn(Camera2d);
        })
        .add_systems(Update, track_system_theme)
        .add_systems(EguiPrimaryContextPass, draw)
        .run();
}

/// Record the OS light/dark preference for `Theme::System`; bevy_egui does
/// not forward it to egui.
fn track_system_theme(
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut changes: bevy::ecs::message::MessageReader<bevy::window::WindowThemeChanged>,
    mut viewer: NonSendMut<Viewer>,
) {
    let light = |theme: bevy::window::WindowTheme| theme == bevy::window::WindowTheme::Light;
    if let Some(change) = changes.read().last() {
        viewer.system_light = Some(light(change.theme));
    } else if viewer.system_light.is_none() {
        // The window's initial theme is filled in from the OS when it is created.
        if let Some(theme) = windows.single().ok().and_then(|window| window.window_theme) {
            viewer.system_light = Some(light(theme));
        }
    }
}

fn home_directory() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::path::MAIN_SEPARATOR.to_string()))
}

fn project_path_for_input(path: &std::path::Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let home = home_directory();
    absolute
        .strip_prefix(&home)
        .unwrap_or(&absolute)
        .to_string_lossy()
        .into_owned()
}

fn project_path_from_input(path: &std::path::Path) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        home_directory().join(path)
    }
}

fn delete_text_before_cursor(text: &mut String, range: Option<egui::text::CCursorRange>) {
    let char_count = text.chars().count();
    let selected = range
        .map(|range| range.as_sorted_char_range())
        .unwrap_or(char_count..char_count);
    let (start, end) = if selected.is_empty() {
        if selected.start == 0 {
            return;
        }
        (selected.start - 1, selected.start)
    } else {
        (selected.start, selected.end)
    };
    let byte_start = text
        .char_indices()
        .nth(start)
        .map_or(text.len(), |(byte, _)| byte);
    let byte_end = text
        .char_indices()
        .nth(end)
        .map_or(text.len(), |(byte, _)| byte);
    text.replace_range(byte_start..byte_end, "");
}

/// Keep editing and clearing a filter inside the popup; only choosing an item closes it.
fn picker_filter(ui: &mut egui::Ui, query: &mut String, hint: &str, focus: bool) {
    ui.horizontal(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(query)
                .hint_text(hint)
                .desired_width(230.0),
        );
        if focus {
            response.request_focus();
        }
        if ui.small_button("×").on_hover_text("Clear filter").clicked() {
            query.clear();
            response.request_focus();
        }
    });
    ui.separator();
}

/// Reserve five result rows plus the filter and other popup controls. The
/// scroll area still shrinks to its contents when fewer entries are available.
fn picker_height(ui: &egui::Ui, extra_rows: usize) -> f32 {
    let row_height =
        ui.spacing().interact_size.y.max(
            ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y,
        ) + ui.spacing().item_spacing.y;
    // Filter, separator, and a little breathing room above the results.
    ((8 + extra_rows) as f32 * row_height).max(ui.spacing().combo_height)
}

fn compact_label(text: &str, limit: usize) -> String {
    if let Some((byte, _)) = text.char_indices().nth(limit) {
        format!("{}…", &text[..byte])
    } else {
        text.to_owned()
    }
}

fn project_menu(ui: &mut egui::Ui, viewer: &mut Viewer) {
    let repo = viewer.comparison.as_ref().map_or(&viewer.repo, |c| &c.repo);
    let name = repo
        .file_name()
        .unwrap_or(repo.as_os_str())
        .to_string_lossy();
    let button = ui
        .button(format!("Project · {}", compact_label(&name, 16)))
        .on_hover_text(repo.to_string_lossy());
    let just_opened = button.clicked();
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let path_id = egui::Id::new("project_path");
            if just_opened {
                // Select the whole path so typing replaces it.
                let mut state = egui::widgets::text_edit::TextEditState::load(ui.ctx(), path_id)
                    .unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(viewer.repo_input.chars().count()),
                    )));
                state.store(ui.ctx(), path_id);
                ui.memory_mut(|memory| memory.request_focus(path_id));
            }
            let path_before_edit = viewer.repo_input.clone();
            let path_response = ui
                .add(
                    egui::TextEdit::singleline(&mut viewer.repo_input)
                        .id(path_id)
                        .desired_width(250.0)
                        .hint_text("path relative to $HOME or absolute"),
                )
                .on_hover_text("Edit a path relative to $HOME or enter an absolute path");
            if path_response.has_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Backspace))
                && viewer.repo_input == path_before_edit
            {
                let range =
                    egui::widgets::text_edit::TextEditState::load(ui.ctx(), path_response.id)
                        .and_then(|state| state.cursor.char_range());
                delete_text_before_cursor(&mut viewer.repo_input, range);
            }
            ui.horizontal(|ui| {
                let mut selected_folder = None;
                if ui.button("Browse…").clicked() {
                    let directory =
                        project_path_from_input(std::path::Path::new(viewer.repo_input.trim()));
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Select project folder")
                        .set_directory(directory)
                        .pick_folder()
                    {
                        selected_folder = Some(path);
                    }
                }
                let open_clicked = ui
                    .add_enabled(
                        !viewer.repo_input.trim().is_empty(),
                        egui::Button::new("Open"),
                    )
                    .on_hover_text("Open this repository")
                    .clicked();
                let enter_pressed = (path_response.lost_focus() || path_response.has_focus())
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let repo_to_open = selected_folder.or_else(|| {
                    (!viewer.repo_input.trim().is_empty() && (open_clicked || enter_pressed)).then(
                        || project_path_from_input(std::path::Path::new(viewer.repo_input.trim())),
                    )
                });
                if let Some(repo) = repo_to_open {
                    open_project(viewer, repo);
                    ui.close();
                }
            });
            if let Some(repo) = recent_projects(ui, viewer) {
                open_project(viewer, repo);
                ui.close();
            }
            ui.separator();
            if ui.button("Reload").clicked() {
                viewer.reload_now();
                ui.close();
            }
        });
}

/// Switch to another repository, starting from its working-tree changes.
fn open_project(viewer: &mut Viewer, repo: std::path::PathBuf) {
    viewer.repo_input = project_path_for_input(&repo);
    viewer.branch_filter.clear();
    viewer.commit_filter.clear();
    viewer.file_filter.clear();
    viewer.repo = repo;
    viewer.target = git::Target::Worktree;
    viewer.history_source = None;
    viewer.history = None;
    viewer.history_limit = 100;
    viewer.reload(None, false);
}

/// Most recent projects that still exist, excluding the open one.
fn other_recent_projects(viewer: &Viewer, limit: usize) -> Vec<std::path::PathBuf> {
    let current = viewer.comparison.as_ref().map(|c| &c.repo);
    viewer
        .settings
        .recent_repos
        .iter()
        .filter(|repo| Some(*repo) != current && repo.is_dir())
        .take(limit)
        .cloned()
        .collect()
}

/// A calm, centered panel for a comparison without changes, with quick
/// actions: pick other revisions or open a recent project.
fn empty_state(ui: &mut egui::Ui, viewer: &mut Viewer, c: &Comparison) {
    use egui::AtomExt;
    let recent = other_recent_projects(viewer, 5);
    let home = home_directory();
    let panel_width = ui.available_width().min(400.0);
    let margin = 20.0;
    let inner_width = (panel_width - 2.0 * margin).max(0.0);
    let mut open = None;
    let mut open_picker = false;
    let mut back_to_worktree = false;
    ui.add_space((ui.available_height() * 0.18).min(160.0));
    ui.vertical_centered(|ui| {
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(10)
            .inner_margin(egui::Margin::same(margin as i8))
            .show(ui, |ui| {
                ui.set_width(inner_width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("No changes").heading().strong());
                    ui.add_space(2.0);
                    ui.weak(if c.working_tree {
                        "The working tree matches HEAD: nothing is staged or modified."
                    } else {
                        "These revisions have identical file trees."
                    });
                });
                ui.add_space(14.0);
                let full = egui::vec2(inner_width, 0.0);
                if viewer.history.is_some() {
                    let button = ui
                        .add(
                            egui::Button::new("Compare with a branch or commit…")
                                .fill(ui.visuals().selection.bg_fill)
                                .truncate()
                                .min_size(full),
                        )
                        .on_hover_text("Open the revision picker in the toolbar");
                    open_picker = button.clicked();
                    ui.add_space(2.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(
                                "Or use the Branch and revision menus in the toolbar.",
                            )
                            .small()
                            .weak(),
                        );
                    });
                }
                if !c.working_tree
                    && ui
                        .add(
                            egui::Button::new("Back to working-tree changes")
                                .truncate()
                                .min_size(full),
                        )
                        .on_hover_text("Show staged and unstaged changes of the checkout")
                        .clicked()
                {
                    back_to_worktree = true;
                }
                if !recent.is_empty() {
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new("RECENT PROJECTS")
                            .small()
                            .strong()
                            .weak(),
                    );
                    ui.add_space(2.0);
                    for repo in &recent {
                        let name = repo
                            .file_name()
                            .unwrap_or(repo.as_os_str())
                            .to_string_lossy()
                            .into_owned();
                        let button = egui::Button::new((
                            egui::RichText::new(compact_label(&name, 28)).strong(),
                            egui::RichText::new(projects::shorten_home(repo, &home))
                                .weak()
                                .small()
                                .atom_shrink(true),
                        ))
                        .truncate()
                        .min_size(full);
                        if ui
                            .add(button)
                            .on_hover_text(repo.to_string_lossy())
                            .clicked()
                        {
                            open = Some(repo.clone());
                        }
                    }
                }
            });
    });
    if let Some(id) = viewer.revision_picker.filter(|_| open_picker) {
        // Same id egui's ComboBox uses for its popup state.
        egui::Popup::open_id(ui.ctx(), id.with("popup"));
        ui.ctx().request_repaint();
    }
    if back_to_worktree {
        viewer.target = git::Target::Worktree;
        let source = viewer.history_source.clone();
        viewer.reload(source, false);
    }
    if let Some(repo) = open {
        open_project(viewer, repo);
    }
}

/// The Recent section of the Project menu; returns a project to open.
fn recent_projects(ui: &mut egui::Ui, viewer: &mut Viewer) -> Option<std::path::PathBuf> {
    if viewer.settings.recent_repos.is_empty() {
        return None;
    }
    ui.separator();
    ui.label(egui::RichText::new("RECENT").small().strong().weak());
    let current = viewer.comparison.as_ref().map(|c| c.repo.clone());
    let home = home_directory();
    let mut choice = None;
    for repo in &viewer.settings.recent_repos {
        let is_current = current.as_ref() == Some(repo);
        let exists = repo.is_dir();
        let name = repo
            .file_name()
            .unwrap_or(repo.as_os_str())
            .to_string_lossy()
            .into_owned();
        let path = compact_label(&projects::shorten_home(repo, &home), 40);
        let mut button = egui::Button::selectable(
            is_current,
            (
                egui::RichText::new(compact_label(&name, 28)).strong(),
                egui::RichText::new(path).weak().small(),
            ),
        );
        if is_current {
            button = button.right_text(egui::RichText::new("current").weak().small());
        }
        let response = ui.add_enabled(exists && !is_current, button);
        let response = if !exists {
            response.on_disabled_hover_text(format!("Folder not found: {}", repo.display()))
        } else if is_current {
            response.on_disabled_hover_text(format!("Current project: {}", repo.display()))
        } else {
            response.on_hover_text(repo.to_string_lossy())
        };
        if response.clicked() {
            choice = Some(repo.clone());
        }
    }
    if ui.small_button("Clear recent").clicked() {
        viewer.settings.recent_repos.clear();
    }
    choice
}

/// Open a folder dropped onto the window, and show a hint while dragging.
fn handle_dropped_folder(ctx: &egui::Context, viewer: &mut Viewer) {
    let (hovering, dropped) = ctx.input(|input| {
        (
            !input.raw.hovered_files.is_empty(),
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone()),
        )
    });
    if let Some(path) = dropped {
        let folder = projects::folder_for_drop(&path, path.is_dir());
        open_project(viewer, folder);
    }
    if hovering {
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drop_overlay"),
        ));
        let visuals = ctx.style().visuals.clone();
        painter.rect_filled(rect, 0, visuals.panel_fill.gamma_multiply(0.85));
        painter.rect_stroke(
            rect.shrink(12.0),
            12,
            egui::Stroke::new(2.0, visuals.selection.stroke.color),
            egui::StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drop a folder to open it",
            egui::FontId::proportional(20.0),
            visuals.text_color(),
        );
    }
}

/// Start a new row unless a `ui.group` of buttons with these labels fits on
/// the current one. Groups are measured up front because egui cannot wrap a
/// group as a unit once it has started laying it out.
fn wrap_before_group(ui: &mut egui::Ui, labels: &[&str]) {
    let spacing = ui.spacing();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let buttons: f32 = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
                + spacing.button_padding.x * 2.0
        })
        .sum();
    let frame = egui::Frame::group(ui.style()).total_margin().sum().x;
    let width = buttons + spacing.item_spacing.x * labels.len().saturating_sub(1) as f32 + frame;
    if width > ui.available_size_before_wrap().x && ui.cursor().left() > ui.max_rect().left() {
        ui.end_row();
    }
}

/// The diff view toggles, laid out inside a wrapping row.
fn view_toggles(ui: &mut egui::Ui, viewer: &mut Viewer) {
    {
        wrap_before_group(ui, &["Inline", "Side by side"]);
        ui.group(|ui| {
            ui.selectable_value(&mut viewer.settings.split, false, "Inline");
            ui.selectable_value(&mut viewer.settings.split, true, "Side by side");
        });
        wrap_before_group(ui, &["Changes", "Full file"]);
        ui.group(|ui| {
            ui.selectable_value(&mut viewer.settings.full, false, "Changes");
            ui.selectable_value(&mut viewer.settings.full, true, "Full file");
        });
    }
}

fn header_chip(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
    egui::Frame::new()
        .fill(ui.visuals().widgets.hovered.bg_fill)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().color(color))
        })
        .inner
}

/// One wrapping row: path, status, change counts, then the view toggles,
/// actions and staging button pushed to the right edge.
fn diff_header(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    c: &Comparison,
    index: usize,
    result: Option<&Result<Arc<Prepared>, String>>,
) {
    let file = &c.files[index];
    let full_path = file.path.to_string_lossy();
    let name = file
        .path
        .file_name()
        .unwrap_or(file.path.as_os_str())
        .to_string_lossy();
    let prepared = result.and_then(|result| result.as_ref().ok());
    let dark = ui.visuals().dark_mode;
    let weak = ui.visuals().weak_text_color();
    // Row 1: file identity on the left (path truncates first), file actions
    // pinned right. Row 2: view toggles, wrapping group by group.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if c.working_tree {
                let unavailable = if file.status == "U" {
                    Some("Resolve merge conflicts first")
                } else if viewer.staging_in_progress() {
                    Some("Updating staging area…")
                } else if viewer.refresh_error.is_some() {
                    Some("Reload the repository before staging")
                } else {
                    None
                };
                let label = if file.staged {
                    "Unstage file"
                } else {
                    "Stage file"
                };
                let button = ui.add_enabled(
                    unavailable.is_none(),
                    egui::Button::new(label).fill(ui.visuals().selection.bg_fill),
                );
                if button
                    .on_disabled_hover_text(unavailable.unwrap_or_default())
                    .clicked()
                {
                    viewer.toggle_staging(&[index]);
                }
            }
            actions_menu(ui, viewer, c, index, prepared);
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // File name first, folder after it, so narrow panes truncate
                // the folder rather than the name.
                let mut job = egui::text::LayoutJob::default();
                let style = ui.style();
                egui::RichText::new(name.as_ref()).strong().append_to(
                    &mut job,
                    style,
                    egui::FontSelection::Default,
                    egui::Align::Center,
                );
                if let Some(parent) = file.path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    egui::RichText::new(format!("  {}/", parent.to_string_lossy()))
                        .color(weak)
                        .append_to(
                            &mut job,
                            style,
                            egui::FontSelection::Default,
                            egui::Align::Center,
                        );
                }
                // The sidebar section shows which side this is; spell it
                // out on hover instead of in a chip.
                let hover = if !c.working_tree {
                    full_path.to_string()
                } else if file.staged {
                    format!("{full_path}\nStaged: HEAD → index")
                } else {
                    format!("{full_path}\nUnstaged: index → working tree")
                };
                ui.add(egui::Label::new(job).truncate())
                    .on_hover_text(hover);
            });
        });
    });
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        if let Some(text) = labels::status_chip(file) {
            let status = if file.untracked {
                'A'
            } else {
                file.status.chars().next().unwrap_or('M')
            };
            header_chip(ui, &text, status_color(status, dark));
        }
        if let Some(prepared) = prepared {
            let (added, removed) = patch::change_counts(&prepared.diff.rows);
            if added + removed > 0 {
                ui.label(egui::RichText::new(format!("+{added}")).color(status_color('A', dark)));
                ui.label(egui::RichText::new(format!("−{removed}")).color(status_color('D', dark)))
                    .on_hover_text(format!("{added} added, {removed} removed lines"));
            }
        }
        ui.add_space(8.0);
        view_toggles(ui, viewer);
    });
}

/// Copy and open actions for the selected file.
fn actions_menu(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    c: &Comparison,
    index: usize,
    prepared: Option<&Arc<Prepared>>,
) -> egui::Response {
    let file = &c.files[index];
    let prepared = prepared.filter(|prepared| !prepared.diff.rows.is_empty());
    ui.menu_button("Actions", |ui| {
        if ui
            .button("Copy path")
            .on_hover_text("Ctrl+Shift+C")
            .clicked()
        {
            ui.ctx().copy_text(file.path.to_string_lossy().into_owned());
            viewer.toasts.info("Copied path");
            ui.close();
        }
        for (label, right, done) in [
            ("Copy old file", false, "Copied old file"),
            ("Copy new file", true, "Copied new file"),
        ] {
            let button = ui.add_enabled(prepared.is_some(), egui::Button::new(label));
            if let Some(prepared) = prepared.filter(|_| button.clicked()) {
                ui.ctx()
                    .copy_text(view::file_text(&prepared.diff.rows, right));
                viewer.toasts.info(done);
                ui.close();
            }
        }
        ui.separator();
        if ui
            .button("Copy as patch")
            .on_hover_text("Copy this file's unified diff")
            .clicked()
        {
            match git::file_patch(c, index) {
                Ok(text) if text.is_empty() => viewer.toasts.info("No changes to copy"),
                Ok(text) => {
                    ui.ctx().copy_text(text);
                    viewer.toasts.info("Copied patch");
                }
                Err(error) => viewer
                    .toasts
                    .error(format!("Could not copy patch: {error}")),
            }
            ui.close();
        }
        let hunks = prepared
            .map(|prepared| patch::hunks(&prepared.diff.rows, 3))
            .unwrap_or_default();
        let hunk_button = ui
            .add_enabled(!hunks.is_empty(), egui::Button::new("Copy hunk"))
            .on_hover_text("Copy the change block at the top of the view as a patch")
            .on_disabled_hover_text("No changed lines in this file");
        // The diff line at the top of the view.
        let top_line = |viewer: &Viewer, prepared: &Prepared, ui: &egui::Ui| {
            let split = viewer.settings.split;
            let full = viewer.settings.full;
            let rows = &prepared.layouts[usize::from(split) + 2 * usize::from(full)];
            let offset = viewer
                .scroll_offsets
                .get(&(file_id(c, index), split, full))
                .copied()
                .unwrap_or(0.0);
            let pitch = CODE_ROW_HEIGHT * viewer.settings.code_zoom + ui.spacing().item_spacing.y;
            overview::top_line(rows, offset, pitch).unwrap_or(0)
        };
        if let Some(prepared) = prepared.filter(|_| hunk_button.clicked()) {
            let line = top_line(viewer, prepared, ui);
            if let Some(hunk) = patch::hunk_at(&hunks, line) {
                ui.ctx()
                    .copy_text(patch::hunk_patch(file, &prepared.diff.rows, hunk));
                viewer.toasts.info("Copied hunk");
            }
            ui.close();
        }
        if c.working_tree {
            let blocks = prepared
                .map(|prepared| patch::change_blocks(&prepared.diff.rows))
                .unwrap_or_default();
            let unavailable = if blocks.is_empty() {
                Some("No changed lines in this file")
            } else {
                viewer.hunk_unavailable(file)
            };
            let label = if file.staged {
                "Unstage hunk at top"
            } else {
                "Stage hunk at top"
            };
            let button = ui
                .add_enabled(unavailable.is_none(), egui::Button::new(label))
                .on_hover_text("The change block at the top of the view; h acts on the current one")
                .on_disabled_hover_text(unavailable.unwrap_or_default());
            if let Some(prepared) = prepared.filter(|_| button.clicked()) {
                let line = top_line(viewer, prepared, ui);
                if let Some(block) = patch::hunk_at(&blocks, line) {
                    viewer.stage_hunk(index, prepared, block);
                }
                ui.close();
            }
        }
        ui.separator();
        let path = c.repo.join(&file.path);
        let exists = std::fs::symlink_metadata(&path).is_ok();
        let open = ui
            .add_enabled(exists, egui::Button::new("Open in editor"))
            .on_hover_text(format!(
                "Open with ${} ({{file}} and {{line}} placeholders) or the system default app",
                actions::EDITOR_VARIABLE
            ))
            .on_disabled_hover_text("This file does not exist in the working tree");
        if open.clicked() {
            let line = prepared
                .and_then(|prepared| patch::first_changed_line(&prepared.diff.rows))
                .unwrap_or(1);
            let sender = viewer.toasts.sender();
            let name = file.path.to_string_lossy().into_owned();
            match actions::open_in_editor(&path, line, move |error| {
                let _ = sender.send((toast::Kind::Error, error));
            }) {
                Ok(()) => viewer.toasts.info(format!("Opening {name}")),
                Err(error) => viewer.toasts.error(error),
            }
            ui.close();
        }
    })
    .response
}

fn current_scroll_key(viewer: &Viewer) -> Option<(egui::Id, bool, bool)> {
    viewer.selected.and_then(|index| {
        viewer.comparison.as_ref().map(|c| {
            (
                file_id(c, index),
                viewer.settings.split,
                viewer.settings.full,
            )
        })
    })
}

/// Code zoom and theme, shown from the toolbar's View menu.
fn view_menu(ui: &mut egui::Ui, viewer: &mut Viewer) {
    ui.menu_button("View", |ui| {
        ui.horizontal(|ui| {
            ui.label("Code zoom");
            let scroll_key = current_scroll_key(viewer);
            if ui
                .add_enabled(viewer.settings.code_zoom > 0.5, egui::Button::new("−"))
                .on_hover_text("Zoom out (Ctrl+−)")
                .clicked()
            {
                adjust_code_zoom(viewer, false, scroll_key);
            }
            ui.label(format!("{:.0}%", viewer.settings.code_zoom * 100.0));
            if ui
                .add_enabled(viewer.settings.code_zoom < 2.0, egui::Button::new("+"))
                .on_hover_text("Zoom in (Ctrl+=)")
                .clicked()
            {
                adjust_code_zoom(viewer, true, scroll_key);
            }
            if ui
                .add_enabled(
                    (viewer.settings.code_zoom - 1.0).abs() > 0.001,
                    egui::Button::new("Reset"),
                )
                .on_hover_text("Reset code zoom to 100%")
                .clicked()
            {
                set_code_zoom(viewer, 1.0, scroll_key);
            }
        });
        ui.separator();
        if ui
            .checkbox(&mut viewer.settings.ignore_whitespace, "Ignore whitespace")
            .on_hover_text("Treat lines that differ only in whitespace as unchanged (git diff -w)")
            .changed()
        {
            viewer.reload_files();
        }
        ui.checkbox(&mut viewer.settings.wrap, "Wrap lines")
            .on_hover_text("Soft-wrap long lines instead of scrolling horizontally");
        ui.separator();
        ui.label("Theme");
        let before = viewer.settings.theme;
        for (theme, label, hint) in [
            (
                settings::Theme::System,
                "System",
                "Follow the operating system (dark if unknown)",
            ),
            (
                settings::Theme::Light,
                "Light",
                "Always use the light theme",
            ),
            (settings::Theme::Dark, "Dark", "Always use the dark theme"),
        ] {
            ui.radio_value(&mut viewer.settings.theme, theme, label)
                .on_hover_text(hint);
        }
        if viewer.settings.theme != before {
            ui.ctx().request_repaint();
        }
    });
}

/// Space left in a wrapping row before trailing controls whose width was
/// measured on the previous frame, so they can be pushed to the right edge.
fn toolbar_picker(
    ui: &mut egui::Ui,
    id: &str,
    label: String,
    extra_rows: usize,
    contents: impl FnOnce(&mut egui::Ui, bool),
) -> egui::Response {
    // Measure the whole trigger before wrapping so the arrow stays beside the label.
    let spacing = ui.spacing();
    let label_width = ui
        .painter()
        .layout_no_wrap(
            label.clone(),
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x;
    // Size to the label, up to a share of the toolbar that grows with the
    // window; longer labels are elided with "…" (callers add hover text).
    let row_width = ui.max_rect().width();
    let max_width = picker_max_width(row_width);
    let width =
        (label_width + spacing.button_padding.x * 2.0 + spacing.icon_spacing + spacing.icon_width)
            .ceil()
            .min(max_width);
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.spacing().interact_size.y),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let was_open = egui::ComboBox::is_open(ui.ctx(), ui.make_persistent_id(id));
            // No minimum width: the button hugs the (possibly elided) label,
            // so the arrow always sits right after it.
            egui::ComboBox::from_id_salt(id)
                .width(0.0)
                .truncate()
                .selected_text(label)
                .height(picker_height(ui, extra_rows))
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.set_min_width(PICKER_POPUP_MIN_WIDTH.min(row_width));
                    contents(ui, was_open)
                })
                .response
        },
    )
    .inner
}

/// Narrowest popup of a toolbar picker, whose button may be much narrower.
const PICKER_POPUP_MIN_WIDTH: f32 = 180.0;

/// Widest a toolbar picker button may grow in a toolbar row of `row_width`:
/// about 30% of the row, but never below what the old fixed cap allowed.
fn picker_max_width(row_width: f32) -> f32 {
    (row_width * 0.3).max(132.0).min(row_width).max(0.0)
}

/// One commit picker entry: `hash  subject…  author · 2d ago`, with full details on hover.
fn commit_row(
    ui: &mut egui::Ui,
    commit: &git::CommitSummary,
    selected: bool,
    now: i64,
) -> egui::Response {
    use egui::AtomExt;
    let meta = format!(
        "{} · {}",
        compact_label(&commit.author, 18),
        projects::relative_time(now, commit.time)
    );
    let button = egui::Button::selectable(
        selected,
        (
            egui::RichText::new(&commit.short_id).monospace(),
            egui::RichText::new(&commit.subject).atom_shrink(true),
        ),
    )
    .right_text(egui::RichText::new(meta).weak())
    .truncate()
    .min_size(egui::vec2(ui.available_width(), 0.0));
    ui.add(button).on_hover_ui(|ui| {
        ui.label(egui::RichText::new(&commit.id).monospace());
        ui.label(format!("{} · {}", commit.author, commit.date));
        ui.label(&commit.subject);
    })
}

fn toolbar(ui: &mut egui::Ui, viewer: &mut Viewer) {
    let mut branch_choice = None;
    let mut target_choice = None;
    let mut load_more = false;
    let mut branch_filter = std::mem::take(&mut viewer.branch_filter);
    let mut commit_filter = std::mem::take(&mut viewer.commit_filter);
    // Lay out the View menu first, pinned right, so the pickers and the
    // comparison line wrap in the space that remains instead of squeezing it.
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        ui.scope(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            view_menu(ui, viewer);
        });
        // Top-aligned: a centered wrapping layout centers its first row in
        // the whole window height once a second row is needed.
        ui.with_layout(
            egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
            |ui| {
                project_menu(ui, viewer);
                if let Some(history) = &viewer.history {
                    let branch_label = if history.source == "HEAD" {
                        history
                            .branches
                            .current
                            .as_deref()
                            .unwrap_or("Detached HEAD")
                    } else {
                        history
                            .source
                            .strip_prefix("refs/heads/")
                            .unwrap_or(&history.source)
                    };
                    toolbar_picker(
                        ui,
                        "branch_selector",
                        format!("Branch · {branch_label}"),
                        0,
                        |ui, was_open| {
                            picker_filter(ui, &mut branch_filter, "Filter branches…", !was_open);
                            let query = view::fold_filter_text(&branch_filter);
                            let mut matches = 0;
                            let current = history
                                .branches
                                .current
                                .as_ref()
                                .filter(|name| history.branches.local.contains(name));
                            let ordered = current.into_iter().chain(
                                history
                                    .branches
                                    .local
                                    .iter()
                                    .filter(|name| Some(*name) != current),
                            );
                            for branch in ordered {
                                if !view::filter_matches(&query, &[branch]) {
                                    continue;
                                }
                                matches += 1;
                                let source = format!("refs/heads/{branch}");
                                let mut button =
                                    egui::Button::selectable(history.source == source, branch)
                                        .min_size(egui::vec2(ui.available_width(), 0.0));
                                if Some(branch) == current {
                                    button =
                                        button.right_text(egui::RichText::new("● current").weak());
                                }
                                let response = ui.add(button);
                                let response = if Some(branch) == current {
                                    response.on_hover_text("Checked-out branch")
                                } else {
                                    response
                                };
                                if response.clicked() {
                                    branch_choice = Some(source);
                                    ui.close();
                                }
                            }
                            if matches == 0 {
                                ui.weak("No matching branches");
                            }
                        },
                    )
                    .on_hover_text(if history.source == "HEAD" {
                        branch_label
                    } else {
                        &history.source
                    });

                    let (selected_label, revision_hint) = match &viewer.target {
                        git::Target::Worktree => (
                            "Working tree".into(),
                            "Working-tree changes (current checkout)".into(),
                        ),
                        git::Target::Branch(name) => (
                            format!("HEAD → {name}"),
                            format!("HEAD → {name}"),
                        ),
                        git::Target::Commit(id) => history
                            .commits
                            .iter()
                            .find(|c| &c.id == id)
                            .map(|c| {
                                (
                                    format!("Commit {}", c.short_id),
                                    format!("{id} — {}", c.subject),
                                )
                            })
                            .unwrap_or_else(|| {
                                (format!("Commit {}", compact_label(id, 8)), id.clone())
                            }),
                    };
                    let revision_picker = toolbar_picker(ui, "commit_selector", selected_label, 3, |ui, was_open| {
                let width = (ui.ctx().content_rect().width() - 48.0).clamp(220.0, 460.0);
                ui.set_min_width(width);
                ui.set_max_width(width);
                picker_filter(ui, &mut commit_filter, "Filter commits…", !was_open);
                if ui
                    .selectable_label(
                        matches!(viewer.target, git::Target::Worktree),
                        "Working tree",
                    )
                    .clicked()
                {
                    target_choice = Some(git::Target::Worktree);
                    ui.close();
                }
                let query = view::fold_filter_text(&commit_filter);
                let mut matches = 0;
                let now = projects::unix_now();
                for commit in &history.commits {
                    if !view::filter_matches(
                        &query,
                        &[
                            &commit.id,
                            &commit.short_id,
                            &commit.subject,
                            &commit.author,
                        ],
                    ) {
                        continue;
                    }
                    matches += 1;
                    let selected =
                        matches!(&viewer.target, git::Target::Commit(id) if id == &commit.id);
                    if commit_row(ui, commit, selected, now).clicked() {
                        target_choice = Some(git::Target::Commit(commit.id.clone()));
                        ui.close();
                    }
                }
                if history.commits.is_empty() {
                    ui.weak("No commits yet");
                } else if matches == 0 {
                    ui.weak("No matching loaded commits");
                }
                if history.has_more
                    && ui
                        .add_enabled(!viewer.loading, egui::Button::new("Load more…"))
                        .clicked()
                {
                    load_more = true;
                    ui.close();
                }
            })
            .on_hover_ui(|ui| {
                ui.label(revision_hint);
                if let Some(c) = viewer.comparison.as_ref().filter(|c| !c.working_tree) {
                    ui.weak(&c.label);
                }
            });
                    viewer.revision_picker = Some(revision_picker.id);
                }
                if let Some(line) = viewer.comparison_line() {
                    // The pickers already name the branch: when the full line
                    // does not fit, prefer `HEAD → Working tree` over eliding,
                    // and move to a row of its own before eliding much.
                    let text_width = |text: &str| {
                        ui.painter()
                            .layout_no_wrap(
                                text.to_owned(),
                                egui::TextStyle::Body.resolve(ui.style()),
                                egui::Color32::PLACEHOLDER,
                            )
                            .size()
                            .x
                    };
                    let short = viewer
                        .comparison_line_short()
                        .unwrap_or_else(|| line.clone());
                    let remaining = ui.available_size_before_wrap().x;
                    let width = if text_width(&short).min(120.0) <= remaining {
                        remaining
                    } else {
                        // Wider than what is left, so egui starts a new row.
                        ui.max_rect().width()
                    };
                    let shown = if text_width(&line) <= width {
                        &line
                    } else {
                        &short
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, ui.spacing().interact_size.y),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(shown).weak()).truncate(),
                            )
                            .on_hover_text(&line);
                        },
                    );
                }
            },
        );
    });
    if let Some(error) = &viewer.history_error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    viewer.branch_filter = branch_filter;
    viewer.commit_filter = commit_filter;
    if let Some(source) = branch_choice {
        viewer.history_source = Some(source.clone());
        viewer.history_limit = 100;
        viewer.reload(Some(source), true);
    } else if let Some(target) = target_choice {
        viewer.target = target;
        let source = viewer.history_source.clone();
        viewer.reload(source, false);
    } else if load_more {
        viewer.history_limit += 100;
        let source = viewer.history_source.clone();
        viewer.reload(source, false);
    }
}

fn sidebar_divider(ctx: &egui::Context) -> egui::Response {
    egui::SidePanel::left("sidebar_divider")
        .exact_width(SIDEBAR_DIVIDER_WIDTH)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            let rect = ui.max_rect().shrink2(egui::vec2(0.0, 4.0));
            let response = ui.interact(rect, ui.id().with("resize"), egui::Sense::drag());
            let color = if response.hovered() || response.dragged() {
                ui.visuals().selection.stroke.color
            } else {
                ui.visuals().window_stroke.color
            };
            let grip = egui::Rect::from_center_size(rect.center(), egui::vec2(3.0, 32.0));
            ui.painter().rect_filled(grip, 2.0, color);
            response.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal)
        })
        .inner
}

/// The default proportional font lacks arrows and other symbols used in the
/// UI (→ ↑ ↓ ● ◐); fall back to the bundled monospace font for those glyphs.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let monospace = fonts
        .families
        .get(&egui::FontFamily::Monospace)
        .and_then(|family| family.first())
        .cloned();
    if let (Some(monospace), Some(proportional)) = (
        monospace,
        fonts.families.get_mut(&egui::FontFamily::Proportional),
    ) && !proportional.contains(&monospace)
    {
        proportional.push(monospace);
    }
    ctx.set_fonts(fonts);
}

fn draw(
    mut contexts: EguiContexts,
    mut viewer: NonSendMut<Viewer>,
    mut store: ResMut<SettingsStore>,
    mut fonts_ready: Local<bool>,
) -> Result {
    let ctx = contexts.ctx_mut()?;
    if !*fonts_ready {
        install_fonts(ctx);
        *fonts_ready = true;
    }
    draw_ui(ctx, &mut viewer);
    store.save_changes(&viewer.settings);
    Ok(())
}

/// Lay out the whole window for one frame: toolbar, sidebar, diff pane,
/// toasts and the shortcuts window. Needs only an egui context, so tests can
/// render it headlessly; fonts and settings persistence are up to the caller.
fn draw_ui(ctx: &egui::Context, viewer: &mut Viewer) {
    viewer.poll();
    let focused = ctx.input(|input| input.raw.focused);
    viewer.schedule_refresh(focused, Instant::now());
    if focused {
        ctx.request_repaint_after(Duration::from_millis(250));
    }
    let copy_path_shortcut = ctx.input(|input| {
        input.modifiers.ctrl && input.modifiers.shift && input.key_pressed(egui::Key::C)
    });
    if copy_path_shortcut {
        if let (Some(comparison), Some(index)) = (&viewer.comparison, viewer.selected) {
            if let Some(file) = comparison.files.get(index) {
                ctx.copy_text(file.path.to_string_lossy().into_owned());
                viewer.toasts.info("Copied path");
            }
        }
    }
    keys::handle_shortcuts(ctx, viewer);
    let light = viewer.is_light(ctx);
    ctx.set_visuals(viewer_visuals(light));
    ctx.style_mut(|style| style.spacing.scroll = scrollbar_style(false));
    let backdrop = if light {
        egui::Color32::from_rgb(232, 229, 235)
    } else {
        egui::Color32::from_rgb(22, 21, 25)
    };
    ctx.layer_painter(egui::LayerId::background())
        .rect_filled(ctx.content_rect(), 0, backdrop);
    let error_color = status_color('D', !light);
    if viewer.staging_pending
        || viewer.refresh_pending
        || viewer.loading
        || (viewer.comparison.is_none() && viewer.error.is_none())
        || viewer
            .selected
            .is_some_and(|i| !viewer.cache.contains_key(&i))
    {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    egui::TopBottomPanel::top("toolbar")
        .show_separator_line(false)
        .frame(pane_frame(
            ctx,
            egui::Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 4,
            },
        ))
        .show(ctx, |ui| toolbar(ui, viewer));
    handle_dropped_folder(ctx, viewer);
    let left_gutter = if viewer.comparison.is_some() { 0 } else { 8 };
    if let Some(c) = viewer.comparison.clone() {
        let max_sidebar_width = (ctx.content_rect().width() - 220.0 - SIDEBAR_DIVIDER_WIDTH)
            .clamp(settings::SIDEBAR_MIN, settings::SIDEBAR_MAX);
        let sidebar_width = viewer
            .sidebar_resize
            .unwrap_or(viewer.settings.sidebar_width)
            .clamp(settings::SIDEBAR_MIN, max_sidebar_width);
        let frame = pane_frame(
            ctx,
            egui::Margin {
                left: 8,
                right: 0,
                top: 4,
                bottom: 8,
            },
        );
        egui::SidePanel::left("files")
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .exact_width(sidebar_width)
            .resizable(false)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    sidebar::panel(ui, viewer, &c);
                });
            });
        let divider = sidebar_divider(ctx);
        if divider.dragged() {
            viewer.sidebar_resize = Some(
                (sidebar_width + divider.drag_delta().x)
                    .clamp(settings::SIDEBAR_MIN, max_sidebar_width),
            );
            ctx.request_repaint();
        }
        if divider.drag_stopped() {
            if let Some(width) = viewer.sidebar_resize.take() {
                let final_delta = ctx.input(|input| input.pointer.delta().x);
                viewer.settings.sidebar_width =
                    (width + final_delta).clamp(settings::SIDEBAR_MIN, max_sidebar_width);
                ctx.request_repaint();
            }
        }
    } else {
        viewer.sidebar_resize = None;
    }
    let frame = pane_frame(
        ctx,
        egui::Margin {
            left: left_gutter,
            right: 8,
            top: 4,
            bottom: 8,
        },
    )
    .inner_margin(egui::Margin::symmetric(12, 10))
    .fill(ctx.style().visuals.extreme_bg_color);
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        if let Some(error) = &viewer.error {
            ui.heading("Could not open comparison");
            ui.colored_label(error_color, error);
            return;
        }
        let Some(c) = viewer.comparison.clone() else {
            ui.spinner();
            ui.label("Reading repository…");
            return;
        };
        let Some(index) = viewer.selected else {
            if !c.files.is_empty() {
                ui.heading("Select a file");
                return;
            }
            empty_state(ui, viewer, &c);
            return;
        };
        let file = &c.files[index];
        let result = viewer.cache.get(&index).cloned();
        diff_header(ui, viewer, &c, index, result.as_ref());
        ui.separator();
        let Some(result) = result else {
            ui.spinner();
            ui.label("Loading diff…");
            return;
        };
        let prepared = match result {
            Ok(p) => p,
            Err(error) => {
                ui.colored_label(error_color, error);
                return;
            }
        };
        if let Some(summary) = &prepared.diff.summary {
            ui.label(summary);
        }
        if prepared.diff.rows.is_empty() {
            return;
        }
        prepared.decorate_in_background(&file.path);
        if prepared.decorations.get().is_none() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let split = viewer.settings.split;
        let wrap = viewer.settings.wrap;
        let expanded = if viewer.settings.full {
            None
        } else {
            viewer.expanded_layout(file_id(&c, index), &prepared, split)
        };
        let rows: &[view::DisplayRow] = match &expanded {
            Some(rows) => rows,
            None => &prepared.layouts[usize::from(split) + 2 * usize::from(viewer.settings.full)],
        };
        let zoom = viewer.settings.code_zoom;
        let row_height = CODE_ROW_HEIGHT * zoom;
        let full = viewer.settings.full;
        let show_change_marks = rows.len() as f32 * row_height > ui.available_height();
        let marks_width = 5.0;
        let overview_scroll_style = scrollbar_style(true);
        let (scroll_width, viewport_width) = if show_change_marks {
            let scroll_width =
                (ui.available_width() - marks_width - ui.spacing().item_spacing.x).max(1.0);
            (
                scroll_width,
                (scroll_width - overview_scroll_style.allocated_width()).max(1.0),
            )
        } else {
            (ui.available_width(), ui.available_width())
        };
        let font = egui::FontId::monospace(13.0 * zoom);
        let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M')).max(1.0);
        let digits = prepared.number_digits;
        // Scroll horizontally only as far as the widest line in this layout.
        let widest = {
            let key = (
                Arc::as_ptr(&prepared) as usize,
                rows.as_ptr() as usize,
                rows.len(),
            );
            match viewer.row_width_cache {
                Some((cached, widest)) if cached == key => widest,
                _ => {
                    let widest = view::max_row_width(rows, &prepared.line_widths);
                    viewer.row_width_cache = Some((key, widest));
                    widest
                }
            }
        };
        let column_width = ((viewport_width - SPLIT_COLUMN_GAP) / 2.0).max(0.0);
        let content_width = gutter_width(
            if split { column_width } else { viewport_width },
            !split,
            glyph,
            digits,
        ) + (widest as f32 + 2.0) * glyph;
        let width = if split {
            column_width
        } else if wrap {
            viewport_width
        } else {
            content_width.max(viewport_width)
        };
        // When wrapping, rows have variable height: wrap at a whole number of
        // monospace glyphs and lay rows out by cumulative visual-line offsets.
        let wrap_geometry = wrap.then(|| {
            let text_width = (width - gutter_width(width, !split, glyph, digits) - 4.0).max(glyph);
            let chars = ((text_width / glyph).floor() as usize).max(1);
            let geometry = Wrap {
                max_width: (chars as f32 + 0.5) * glyph,
                line_height: row_height,
            };
            (chars, geometry)
        });
        let horizontal_offset = if split {
            let (old_heading, new_heading) = labels::column_labels(&viewer.target, &c, file);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPLIT_COLUMN_GAP;
                for heading in [old_heading, new_heading] {
                    ui.add_sized(
                        [width, ui.text_style_height(&egui::TextStyle::Body)],
                        egui::Label::new(egui::RichText::new(heading).weak())
                            .truncate()
                            .halign(egui::Align::LEFT),
                    );
                }
            });
            split_horizontal_scroll(
                ui,
                file_id(&c, index),
                viewport_width,
                if wrap { 0.0 } else { content_width - width }.max(0.0),
            )
        } else {
            0.0
        };
        let scroll = if split || wrap || content_width <= viewport_width {
            egui::ScrollArea::vertical()
        } else {
            egui::ScrollArea::both()
        };
        let scroll_key = (file_id(&c, index), split, full);
        let mut restore_offset = viewer
            .pending_scroll
            .filter(|(key, _)| *key == scroll_key)
            .map(|(_, offset)| offset);
        if restore_offset.is_some() {
            viewer.pending_scroll = None;
        }
        let row_spacing = ui.spacing().item_spacing.y;
        let chars_per_line = wrap_geometry.map_or(0, |(chars, _)| chars);
        let wrap_offsets = wrap_geometry.map(|(chars, _)| {
            let key = (scroll_key.0, rows.as_ptr() as usize, rows.len(), chars);
            match &viewer.wrap_cache {
                Some((cached, offsets)) if *cached == key => offsets.clone(),
                _ => {
                    let offsets =
                        Arc::new(view::wrapped_offsets(rows, &prepared.line_widths, chars));
                    viewer.wrap_cache = Some((key, offsets.clone()));
                    offsets
                }
            }
        });
        // Keep the top row in place when wrapping changes the row geometry.
        if let Some(anchor) = viewer.code_anchor.filter(|anchor| {
            anchor.key == scroll_key
                && (anchor.wrap || wrap)
                && (anchor.wrap, anchor.zoom, anchor.chars_per_line) != (wrap, zoom, chars_per_line)
        }) {
            restore_offset = Some(code_row_top(
                anchor.row.min(rows.len()),
                row_height,
                row_spacing,
                wrap_offsets.as_deref().map(Vec::as_slice),
            ));
        }
        let pitch = row_height + row_spacing;
        let viewport = ui.available_height();
        let wrapped = wrap_offsets.as_deref().map(Vec::as_slice);
        let row_at = |y: f32| code_row_at(y, row_height, row_spacing, wrapped);
        let row_top =
            |row: usize| code_row_top(row.min(rows.len()), row_height, row_spacing, wrapped);
        let geometry: Option<keys::RowGeometry> = wrapped.map(|_| {
            (
                &row_at as &dyn Fn(f32) -> usize,
                &row_top as &dyn Fn(usize) -> f32,
            )
        });
        if let Some(offset) = keys::take_change_jump(
            viewer,
            scroll_key,
            rows,
            &prepared.diff,
            pitch,
            viewport,
            geometry,
        ) {
            restore_offset = Some(offset);
        }
        let cursor = viewer
            .change_cursor
            .filter(|(key, _)| *key == scroll_key)
            .map(|(_, row)| row);
        if std::mem::take(&mut viewer.hunk_key) && c.working_tree {
            let offset = restore_offset
                .or_else(|| viewer.scroll_offsets.get(&scroll_key).copied())
                .unwrap_or(0.0);
            let (top, bottom) = (row_at(offset), row_at(offset + viewport));
            match keys::current_block(rows, &prepared.diff, cursor, top, bottom)
                .and_then(|start| keys::block_lines(rows, &prepared.diff, start))
            {
                Some(block) => viewer.stage_hunk(index, &prepared, block),
                None => viewer.toasts.info("No change block in view"),
            }
        }
        let hunk_buttons = c.working_tree.then(|| HunkButtons {
            staged: file.staged,
            whole_file: file.untracked
                || file.status.starts_with('A')
                || file.status.starts_with('D'),
            unavailable: viewer.hunk_unavailable(file),
            current: cursor,
            clicked: std::cell::Cell::new(None),
        });
        let scroll = scroll
            .id_salt(scroll_key)
            .auto_shrink([false, false])
            .scroll_bar_visibility(if show_change_marks {
                egui::scroll_area::ScrollBarVisibility::AlwaysVisible
            } else {
                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
            });
        let scroll = restore_code_scroll(scroll, restore_offset);
        let wrap_line = wrap_geometry.map(|(_, geometry)| geometry);
        let show_code = |scroll_ui: &mut egui::Ui, scroll: egui::ScrollArea| match (
            wrap_offsets.as_deref(),
            wrap_line,
        ) {
            (Some(offsets), Some(geometry)) => scroll.show_viewport(scroll_ui, |ui, viewport| {
                render_wrapped_rows(
                    ui,
                    viewport,
                    rows,
                    offsets,
                    split,
                    width,
                    &prepared,
                    zoom,
                    geometry,
                    hunk_buttons.as_ref(),
                )
            }),
            _ => scroll.show_rows(scroll_ui, row_height, rows.len(), |scroll_ui, range| {
                render_code_rows(
                    scroll_ui,
                    range,
                    rows,
                    split,
                    width,
                    row_height,
                    &prepared,
                    horizontal_offset,
                    zoom,
                    hunk_buttons.as_ref(),
                )
            }),
        };
        let output = if show_change_marks {
            let viewport_height = ui.available_height();
            ui.horizontal(|ui| {
                let output = ui
                    .allocate_ui_with_layout(
                        egui::vec2(scroll_width, viewport_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |scroll_ui| {
                            style_reserved_scrollbar(scroll_ui);
                            show_code(scroll_ui, scroll)
                        },
                    )
                    .inner;
                let (marks_rect, marks) = ui.allocate_exact_size(
                    egui::vec2(marks_width, output.inner_rect.height()),
                    egui::Sense::click_and_drag(),
                );
                let viewport = output.inner_rect.height();
                let content = output.content_size.y;
                let (top, bottom) =
                    overview::visible_fraction(output.state.offset.y, viewport, content);
                ui.painter().rect_filled(
                    egui::Rect::from_x_y_ranges(
                        marks_rect.x_range(),
                        marks_rect.top() + top * marks_rect.height()
                            ..=marks_rect.top() + bottom * marks_rect.height(),
                    ),
                    2.0,
                    ui.visuals().weak_text_color().gamma_multiply(0.18),
                );
                paint_change_overview(ui, marks_rect, rows, &prepared.diff);
                let marks = marks
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Click or drag to jump to changes");
                if let Some(pointer) = marks
                    .interact_pointer_pos()
                    .filter(|_| marks.is_pointer_button_down_on())
                {
                    let fraction = (pointer.y - marks_rect.top()) / marks_rect.height().max(1.0);
                    let mut state = output.state;
                    state.offset.y = overview::scroll_offset_for(fraction, viewport, content);
                    state.store(ui.ctx(), output.id);
                    ui.ctx().request_repaint();
                }
                output
            })
            .inner
        } else {
            show_code(ui, scroll)
        };
        viewer
            .scroll_offsets
            .insert(scroll_key, output.state.offset.y);
        viewer.code_anchor = Some(CodeAnchor {
            key: scroll_key,
            wrap,
            zoom,
            chars_per_line,
            row: code_row_at(
                output.state.offset.y,
                row_height,
                row_spacing,
                wrap_offsets.as_deref().map(Vec::as_slice),
            ),
        });
        if let Some(lines) = output.inner {
            viewer.reveal_lines(scroll_key.0, &prepared, lines);
            ui.ctx().request_repaint();
        }
        if let Some(block) = hunk_buttons
            .and_then(|hunks| hunks.clicked.get())
            .and_then(|start| keys::block_lines(rows, &prepared.diff, start))
        {
            viewer.stage_hunk(index, &prepared, block);
        }
    });
    let refresh_error = viewer
        .refresh_error
        .as_ref()
        .map(|error| format!("Auto-refresh failed: {error}"));
    viewer.toasts.sync(
        "refresh",
        refresh_error,
        Some(("Retry", toast::Action::RetryRefresh)),
    );
    let staging_error = viewer.staging_error.clone();
    viewer.toasts.sync("staging", staging_error, None);
    for event in viewer.toasts.show(ctx) {
        match event {
            toast::Event::Action(toast::Action::RetryRefresh) => viewer.reload_now(),
            toast::Event::Dismissed("staging") => viewer.staging_error = None,
            toast::Event::Dismissed(_) => {}
        }
    }
    viewer.pending_scroll = None;
    viewer.change_jump = None;
    viewer.hunk_key = false;
    keys::shortcuts_window(ctx, &mut viewer.show_shortcuts);
}

fn split_horizontal_scroll(
    ui: &mut egui::Ui,
    file: egui::Id,
    viewport_width: f32,
    max_offset: f32,
) -> f32 {
    if max_offset == 0.0 {
        return 0.0;
    }

    let salt = (file, "code-horizontal");
    let mut scroll = egui::ScrollArea::horizontal()
        .id_salt(salt)
        .max_width(viewport_width)
        .auto_shrink([false, true]);

    // Both code columns are fixed in place. Route horizontal gestures over the
    // diff to their shared scrollbar and leave vertical input for the rows.
    let mut diff_rect = ui.available_rect_before_wrap();
    diff_rect.set_width(viewport_width);
    if ui.rect_contains_pointer(diff_rect) && ui.ctx().dragged_id().is_none() {
        let delta = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.x));
        if delta != 0.0 {
            let id = ui.make_persistent_id(egui::Id::new(salt));
            let state = egui::scroll_area::State::load(ui.ctx(), id).unwrap_or_default();
            let offset = (state.offset.x - delta).clamp(0.0, max_offset);
            scroll = scroll.horizontal_scroll_offset(offset);
            ui.ctx().request_repaint();
        }
    }

    let original_style = ui.style().clone();
    style_reserved_scrollbar(ui);
    let output = scroll.show(ui, |ui| {
        ui.allocate_space(egui::vec2(viewport_width + max_offset, 1.0));
    });
    ui.set_style(original_style);
    output.state.offset.x
}

fn adjust_code_zoom(
    viewer: &mut Viewer,
    zoom_in: bool,
    scroll_key: Option<(egui::Id, bool, bool)>,
) {
    let old_zoom = viewer.settings.code_zoom;
    let new_zoom = if zoom_in {
        (old_zoom + 0.1).min(2.0)
    } else {
        (old_zoom - 0.1).max(0.5)
    };
    set_code_zoom(viewer, new_zoom, scroll_key);
}

fn set_code_zoom(viewer: &mut Viewer, new_zoom: f32, scroll_key: Option<(egui::Id, bool, bool)>) {
    let old_zoom = viewer.settings.code_zoom;
    if (new_zoom - old_zoom).abs() < f32::EPSILON {
        return;
    }

    let old_offset = scroll_key
        .and_then(|key| viewer.scroll_offsets.get(&key).copied())
        .unwrap_or(0.0);
    viewer.settings.code_zoom = new_zoom;
    viewer.pending_scroll = scroll_key.map(|key| {
        (
            key,
            preserve_scroll_anchor(
                old_offset,
                CODE_ROW_HEIGHT * old_zoom,
                CODE_ROW_HEIGHT * new_zoom,
            ),
        )
    });
}

#[allow(clippy::too_many_arguments)]
fn render_code_rows(
    ui: &mut egui::Ui,
    range: std::ops::Range<usize>,
    rows: &[view::DisplayRow],
    split: bool,
    width: f32,
    row_height: f32,
    prepared: &Prepared,
    horizontal_offset: f32,
    zoom: f32,
    hunks: Option<&HunkButtons>,
) -> Option<std::ops::Range<usize>> {
    let row_width = if split {
        width * 2.0 + SPLIT_COLUMN_GAP
    } else {
        width
    };
    ui.set_min_width(row_width);
    let mut reveal = None;
    let mut drawn = Vec::new();
    for row_index in range {
        let top_left = ui.cursor().min;
        drawn.push((
            row_index,
            egui::Rect::from_min_size(top_left, egui::vec2(row_width, row_height)),
        ));
        reveal = render_code_row(
            ui,
            row_index,
            rows,
            split,
            width,
            row_height,
            prepared,
            horizontal_offset,
            zoom,
            None,
        )
        .or(reveal);
    }
    if let Some(hunks) = hunks {
        hunk_buttons(ui, hunks, rows, &prepared.diff, &drawn, row_height, zoom);
    }
    reveal
}

/// Render soft-wrapped rows whose heights follow `offsets` (see
/// [`view::wrapped_offsets`]), painting only those inside `viewport`.
#[allow(clippy::too_many_arguments)]
fn render_wrapped_rows(
    ui: &mut egui::Ui,
    viewport: egui::Rect,
    rows: &[view::DisplayRow],
    offsets: &[usize],
    split: bool,
    width: f32,
    prepared: &Prepared,
    zoom: f32,
    wrap: Wrap,
    hunks: Option<&HunkButtons>,
) -> Option<std::ops::Range<usize>> {
    let spacing = ui.spacing().item_spacing.y;
    let line_height = wrap.line_height;
    let top = |row: usize| code_row_top(row, line_height, spacing, Some(offsets));
    let row_width = if split {
        width * 2.0 + SPLIT_COLUMN_GAP
    } else {
        width
    };
    ui.set_height((top(rows.len()) - spacing).max(0.0));
    ui.set_min_width(row_width);
    let origin = ui.max_rect().min;
    let mut row_index = code_row_at(viewport.min.y, line_height, spacing, Some(offsets));
    let mut reveal = None;
    let mut drawn = Vec::new();
    while row_index < rows.len() && top(row_index) < viewport.max.y {
        let height = (offsets[row_index + 1] - offsets[row_index]) as f32 * line_height;
        let rect = egui::Rect::from_min_size(
            origin + egui::vec2(0.0, top(row_index)),
            egui::vec2(row_width, height),
        );
        drawn.push((row_index, rect));
        reveal = ui
            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                render_code_row(
                    ui,
                    row_index,
                    rows,
                    split,
                    width,
                    height,
                    prepared,
                    0.0,
                    zoom,
                    Some(wrap),
                )
            })
            .inner
            .or(reveal);
        row_index += 1;
    }
    if let Some(hunks) = hunks {
        hunk_buttons(ui, hunks, rows, &prepared.diff, &drawn, line_height, zoom);
    }
    reveal
}

/// Per-hunk staging controls drawn over the code rows (working tree only).
struct HunkButtons {
    /// The viewed entry is the Staged section's: its blocks are unstaged.
    staged: bool,
    /// New, deleted or untracked file: its one block is the whole file.
    whole_file: bool,
    /// Why the buttons are disabled, if they are.
    unavailable: Option<&'static str>,
    /// Start row of the keyboard-current change block.
    current: Option<usize>,
    /// Start row of the block whose button was clicked this frame.
    clicked: std::cell::Cell<Option<usize>>,
}

/// Draw a Stage hunk / Unstage hunk button at the right end of the first row
/// of the hovered and of the keyboard-current change block. `drawn` are the
/// rows rendered this frame with their rectangles; `line_height` is the
/// height of a row's first visual line. Drawn after the rows so the button
/// is on top, while the rest of each row keeps its text selection.
fn hunk_buttons(
    ui: &mut egui::Ui,
    hunks: &HunkButtons,
    rows: &[view::DisplayRow],
    diff: &FileDiff,
    drawn: &[(usize, egui::Rect)],
    line_height: f32,
    zoom: f32,
) {
    let hovered = drawn
        .iter()
        .find(|(_, rect)| ui.rect_contains_pointer(*rect))
        .and_then(|&(row, _)| keys::block_start_of(rows, diff, row));
    let mut starts: Vec<usize> = hovered.into_iter().chain(hunks.current).collect();
    starts.dedup();
    let label = if hunks.staged {
        "Unstage hunk"
    } else {
        "Stage hunk"
    };
    let hover = match (hunks.staged, hunks.whole_file) {
        (false, false) => "Add this change block to the index (h)",
        (true, false) => "Remove this change block from the index (h)",
        (false, true) => "This block is the whole file: stages the file (h)",
        (true, true) => "This block is the whole file: unstages the file (h)",
    };
    let font = egui::FontId::proportional(11.0 * zoom.clamp(0.8, 1.5));
    for start in starts {
        let Some(&(_, rect)) = drawn.iter().find(|(row, _)| *row == start) else {
            continue;
        };
        if keys::block_start_of(rows, diff, start) != Some(start) {
            continue;
        }
        let text =
            ui.painter()
                .layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::WHITE);
        let size = egui::vec2(
            text.size().x + 12.0,
            (line_height - 2.0).clamp(10.0, text.size().y + 4.0),
        );
        let right = rect.right().min(ui.clip_rect().right()) - 6.0;
        let button_rect = egui::Rect::from_min_size(
            egui::pos2(right - size.x, rect.top() + (line_height - size.y) / 2.0),
            size,
        );
        let fill = ui.visuals().widgets.inactive.bg_fill;
        let response = ui
            .add_enabled_ui(hunks.unavailable.is_none(), |ui| {
                ui.put(
                    button_rect,
                    egui::Button::new(egui::RichText::new(label).font(font.clone()))
                        .fill(fill)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(4),
                )
            })
            .inner
            .on_hover_text(hover)
            .on_disabled_hover_text(hunks.unavailable.unwrap_or_default());
        if response.clicked() {
            hunks.clicked.set(Some(start));
        }
    }
}

/// Top of `row` in the code scroll area. `offsets` are cumulative visual
/// lines when wrapping; otherwise every row is one line tall.
fn code_row_top(row: usize, line_height: f32, spacing: f32, offsets: Option<&[usize]>) -> f32 {
    let lines = offsets.map_or(row, |offsets| offsets[row.min(offsets.len() - 1)]);
    lines as f32 * line_height + row as f32 * spacing
}

/// The row at vertical position `y` of the code scroll area.
fn code_row_at(y: f32, line_height: f32, spacing: f32, offsets: Option<&[usize]>) -> usize {
    let y = if y.is_finite() { y.max(0.0) } else { 0.0 };
    match offsets {
        None => (y / (line_height + spacing).max(f32::EPSILON)) as usize,
        Some(offsets) => {
            let rows = offsets.len().saturating_sub(1);
            // First row whose bottom edge lies below `y`.
            let (mut low, mut high) = (0, rows);
            while low < high {
                let middle = (low + high) / 2;
                if code_row_top(middle + 1, line_height, spacing, Some(offsets)) <= y {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            low
        }
    }
}

/// Lines revealed per click by the partial-expansion controls of a gap.
const GAP_STEP: usize = 20;

/// Render a collapsed-context row. Returns the diff lines to reveal when the
/// row or one of its partial-expansion buttons was clicked.
#[allow(clippy::too_many_arguments)]
fn gap_row(
    ui: &mut egui::Ui,
    rows: &[view::DisplayRow],
    row_index: usize,
    count: usize,
    row_width: f32,
    row_height: f32,
    prepared: &Prepared,
    zoom: f32,
) -> Option<std::ops::Range<usize>> {
    let total = prepared.diff.rows.len();
    let hidden = view::gap_lines(rows, row_index, total);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(row_width, row_height), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Click to show {count} hidden lines"));
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let body = egui::TextStyle::Body.resolve(ui.style());
    let font = egui::FontId::new(body.size * zoom, body.family);
    let mut text = format!("··· {count} unchanged lines ···");
    let context = (hidden.end < total)
        .then(|| view::function_context(&prepared.diff.rows, &prepared.functions, hidden.end))
        .flatten();
    if let Some(context) = context {
        text.push_str("   ");
        text.push_str(context);
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let text_rect = painter.text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font.clone(),
        ui.visuals().weak_text_color(),
    );
    let mut reveal = response.clicked().then(|| hidden.clone());
    if count > 2 * GAP_STEP {
        let mut x = text_rect.right() + 12.0;
        for (label, hover, lines, available) in [
            (
                format!("↓ {GAP_STEP}"),
                "Show more lines below the previous change",
                hidden.start..hidden.start + GAP_STEP,
                hidden.start > 0,
            ),
            (
                format!("↑ {GAP_STEP}"),
                "Show more lines above the next change",
                hidden.end - GAP_STEP..hidden.end,
                hidden.end < total,
            ),
        ] {
            if !available {
                continue;
            }
            let button_rect = egui::Rect::from_min_size(
                egui::pos2(x, rect.top()),
                egui::vec2(42.0 * zoom, row_height),
            );
            if ui
                .put(
                    button_rect,
                    egui::Button::new(egui::RichText::new(label).font(font.clone())).small(),
                )
                .on_hover_text(hover)
                .clicked()
            {
                reveal = Some(lines);
            }
            x = button_rect.right() + 4.0;
        }
    }
    reveal
}

#[allow(clippy::too_many_arguments)]
fn render_code_row(
    ui: &mut egui::Ui,
    row_index: usize,
    rows: &[view::DisplayRow],
    split: bool,
    width: f32,
    row_height: f32,
    prepared: &Prepared,
    horizontal_offset: f32,
    zoom: f32,
    wrap: Option<Wrap>,
) -> Option<std::ops::Range<usize>> {
    let row = &rows[row_index];
    ui.push_id(row_index, |ui| {
        if let Some(count) = row.gap {
            let row_width = if split {
                width * 2.0 + SPLIT_COLUMN_GAP
            } else {
                width
            };
            return gap_row(
                ui, rows, row_index, count, row_width, row_height, prepared, zoom,
            );
        } else if split {
            let row_size = egui::vec2(width * 2.0 + SPLIT_COLUMN_GAP, row_height);
            let (row_rect, _) = ui.allocate_exact_size(row_size, egui::Sense::hover());
            let left_rect = egui::Rect::from_min_size(row_rect.min, egui::vec2(width, row_height));
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(row_rect.left() + width + SPLIT_COLUMN_GAP, row_rect.top()),
                egui::vec2(width, row_height),
            );
            cell(
                ui,
                prepared,
                row.left,
                false,
                false,
                left_rect,
                horizontal_offset,
                zoom,
                wrap,
            );
            cell(
                ui,
                prepared,
                row.right,
                true,
                false,
                right_rect,
                horizontal_offset,
                zoom,
                wrap,
            );
        } else {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::hover());
            cell(ui, prepared, row.left, false, true, rect, 0.0, zoom, wrap);
        }
        None
    })
    .inner
}

fn paint_change_overview(
    ui: &egui::Ui,
    rect: egui::Rect,
    rows: &[view::DisplayRow],
    diff: &FileDiff,
) {
    if rows.is_empty() || rect.height() <= 0.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    for (row_index, row) in rows.iter().enumerate() {
        let mut removed = false;
        let mut added = false;
        for line_index in [row.left, row.right].into_iter().flatten() {
            match diff.rows.get(line_index).map(|line| line.kind) {
                Some(LineKind::Removed) => removed = true,
                Some(LineKind::Added) => added = true,
                _ => {}
            }
        }
        if !removed && !added {
            continue;
        }
        let y = rect.top() + ((row_index as f32 + 0.5) / rows.len() as f32) * rect.height();
        let mark_height = 3.0_f32.min(rect.height());
        if removed && added {
            let half = rect.width() / 2.0;
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), y - mark_height / 2.0),
                    egui::vec2(half, mark_height),
                ),
                0.0,
                status_color('D', ui.visuals().dark_mode),
            );
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left() + half, y - mark_height / 2.0),
                    egui::vec2(rect.width() - half, mark_height),
                ),
                0.0,
                status_color('A', ui.visuals().dark_mode),
            );
        } else {
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), y - mark_height / 2.0),
                    egui::vec2(rect.width(), mark_height),
                ),
                0.0,
                status_color(if removed { 'D' } else { 'A' }, ui.visuals().dark_mode),
            );
        }
    }
}

fn preserve_scroll_anchor(offset: f32, old_row_height: f32, new_row_height: f32) -> f32 {
    if !offset.is_finite()
        || !old_row_height.is_finite()
        || !new_row_height.is_finite()
        || old_row_height <= 0.0
        || new_row_height <= 0.0
    {
        return 0.0;
    }
    (offset.max(0.0) / old_row_height) * new_row_height
}

fn restore_code_scroll(scroll: egui::ScrollArea, offset: Option<f32>) -> egui::ScrollArea {
    // show_rows includes inter-row spacing in the content height. Let egui clamp
    // against its measured bounds, including any horizontal scrollbar, rather
    // than truncating a valid offset on each automatic refresh.
    match offset {
        Some(offset) if offset.is_finite() => scroll.vertical_scroll_offset(offset.max(0.0)),
        _ => scroll,
    }
}

/// Width of the line-number gutter at the start of a code cell.
fn gutter_width(cell_width: f32, inline: bool, glyph: f32, digits: usize) -> f32 {
    gutter(cell_width, inline, glyph, digits).width
}

/// Horizontal layout of a code cell's line-number gutter, relative to the
/// cell's left edge: right edges of the old and new line numbers (inline
/// shows both; side by side only `new_right`), and the `+`/`−` marker.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Gutter {
    old_right: f32,
    new_right: f32,
    marker: f32,
    width: f32,
}

/// Size the gutter for `digits`-digit line numbers in a monospace font whose
/// glyphs are `glyph` wide. Side-by-side gutters take at most 60% of a cell.
fn gutter(cell_width: f32, inline: bool, glyph: f32, digits: usize) -> Gutter {
    let numbers = digits.max(1) as f32 * glyph;
    let pad = glyph;
    if inline {
        let old_right = pad + numbers;
        let new_right = old_right + 1.5 * glyph + numbers;
        let marker = new_right + glyph;
        return Gutter {
            old_right,
            new_right,
            marker,
            width: marker + 2.5 * glyph,
        };
    }
    let new_right = pad + numbers;
    let marker = new_right + glyph;
    let width = marker + 2.5 * glyph;
    let scale = (cell_width * 0.6 / width).clamp(0.0, 1.0);
    Gutter {
        old_right: new_right * scale,
        new_right: new_right * scale,
        marker: marker * scale,
        width: width * scale,
    }
}

/// Stronger background for the changed words of a paired line.
fn emphasis_background(kind: LineKind, dark_mode: bool) -> egui::Color32 {
    match (kind, dark_mode) {
        (LineKind::Added, true) => egui::Color32::from_rgb(45, 108, 72),
        (LineKind::Added, false) => egui::Color32::from_rgb(160, 228, 180),
        (LineKind::Removed, true) => egui::Color32::from_rgb(122, 48, 59),
        (LineKind::Removed, false) => egui::Color32::from_rgb(246, 176, 183),
        _ => egui::Color32::TRANSPARENT,
    }
}

/// Lay out one code line with syntax colors and intra-line emphasis. Byte
/// ranges refer to the original text; tabs display as four spaces.
#[allow(clippy::too_many_arguments)]
fn code_job(
    text: &str,
    syntax: &[highlight::Span],
    emphasis: &[std::ops::Range<usize>],
    font: egui::FontId,
    plain: egui::Color32,
    strong: egui::Color32,
    dark_mode: bool,
    wrap: Option<Wrap>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    match wrap {
        Some(wrap) => {
            job.wrap.max_width = wrap.max_width;
            job.wrap.break_anywhere = true;
        }
        None => job.wrap.max_width = f32::INFINITY,
    }
    let mut cuts: Vec<usize> = syntax
        .iter()
        .map(|span| span.end)
        .chain(emphasis.iter().flat_map(|range| [range.start, range.end]))
        .filter(|&cut| cut > 0 && cut < text.len() && text.is_char_boundary(cut))
        .collect();
    cuts.push(text.len());
    cuts.sort_unstable();
    cuts.dedup();
    let (mut start, mut span, mut changed) = (0, 0, 0);
    for end in cuts {
        if end <= start {
            continue;
        }
        while span < syntax.len() && syntax[span].end <= start {
            span += 1;
        }
        while changed < emphasis.len() && emphasis[changed].end <= start {
            changed += 1;
        }
        let color = syntax
            .get(span)
            .map_or(plain, |span| if dark_mode { span.dark } else { span.light });
        let emphasized = emphasis
            .get(changed)
            .is_some_and(|range| range.start <= start);
        job.append(
            &text[start..end].replace('\t', "    "),
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                background: if emphasized {
                    strong
                } else {
                    egui::Color32::TRANSPARENT
                },
                line_height: wrap.map(|wrap| wrap.line_height),
                ..Default::default()
            },
        );
        start = end;
    }
    job
}

fn cell(
    ui: &mut egui::Ui,
    prepared: &Prepared,
    index: Option<usize>,
    right: bool,
    inline: bool,
    rect: egui::Rect,
    horizontal_offset: f32,
    zoom: f32,
    wrap: Option<Wrap>,
) {
    let Some(index) = index else {
        return;
    };
    let row = &prepared.diff.rows[index];
    let dark_mode = ui.visuals().dark_mode;
    let (background, foreground, prefix) = match row.kind {
        LineKind::Added if dark_mode => (
            egui::Color32::from_rgb(27, 57, 42),
            status_color('A', true),
            "+",
        ),
        LineKind::Added => (
            egui::Color32::from_rgb(222, 247, 229),
            status_color('A', false),
            "+",
        ),
        LineKind::Removed if dark_mode => (
            egui::Color32::from_rgb(65, 33, 39),
            status_color('D', true),
            "−",
        ),
        LineKind::Removed => (
            egui::Color32::from_rgb(252, 226, 228),
            status_color('D', false),
            "−",
        ),
        LineKind::Note => (
            if dark_mode {
                egui::Color32::from_rgb(37, 41, 50)
            } else {
                egui::Color32::from_gray(232)
            },
            if dark_mode {
                egui::Color32::from_gray(150)
            } else {
                egui::Color32::from_gray(90)
            },
            " ",
        ),
        LineKind::Context => (
            egui::Color32::TRANSPARENT,
            if dark_mode {
                egui::Color32::from_gray(205)
            } else {
                egui::Color32::from_gray(35)
            },
            " ",
        ),
    };
    ui.painter().rect_filled(rect, 0.0, background);
    let font = egui::FontId::monospace(13.0 * zoom);
    let color = if dark_mode {
        egui::Color32::from_gray(130)
    } else {
        egui::Color32::from_gray(120)
    };
    let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M')).max(1.0);
    let gutter = gutter(rect.width(), inline, glyph, prepared.number_digits);
    let gutter_width = gutter.width;
    // Wrapped rows keep their line numbers beside the first visual line.
    let center = wrap.map_or(rect.center().y, |wrap| rect.top() + wrap.line_height / 2.0);
    if inline {
        ui.painter().text(
            egui::pos2(rect.left() + gutter.old_right, center),
            egui::Align2::RIGHT_CENTER,
            row.old.map_or_else(String::new, |n| n.to_string()),
            font.clone(),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.left() + gutter.new_right, center),
            egui::Align2::RIGHT_CENTER,
            row.new.map_or_else(String::new, |n| n.to_string()),
            font.clone(),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.left() + gutter.marker, center),
            egui::Align2::LEFT_CENTER,
            prefix,
            font.clone(),
            foreground,
        );
    } else {
        let line_number = if right { row.new } else { row.old };
        ui.painter().text(
            egui::pos2(rect.left() + gutter.new_right, center),
            egui::Align2::RIGHT_CENTER,
            line_number.map_or_else(String::new, |n| n.to_string()),
            font.clone(),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.left() + gutter.marker, center),
            egui::Align2::LEFT_CENTER,
            prefix,
            font.clone(),
            foreground,
        );
    }
    let text_rect = egui::Rect::from_min_max(rect.min + egui::vec2(gutter_width, 0.0), rect.max);
    let mut text_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect.translate(egui::vec2(-horizontal_offset, 0.0)))
            .layout(if wrap.is_some() {
                egui::Layout::top_down(egui::Align::Min)
            } else {
                egui::Layout::left_to_right(egui::Align::Center)
            }),
    );
    text_ui.set_clip_rect(text_rect.intersect(ui.clip_rect()));
    let decorations = prepared.decorations.get();
    let syntax = decorations
        .and_then(|d| d.syntax.get(index))
        .map_or(&[][..], Vec::as_slice);
    let emphasis = decorations
        .and_then(|d| d.emphasis.get(&index))
        .map_or(&[][..], Vec::as_slice);
    let job = code_job(
        &row.text,
        syntax,
        emphasis,
        font,
        foreground,
        emphasis_background(row.kind, dark_mode),
        dark_mode,
        wrap,
    );
    let galley = text_ui.painter().layout_job(job);
    text_ui.add(egui::Label::new(galley).selectable(true));
}

#[cfg(test)]
mod zoom_tests {
    use super::{egui, preserve_scroll_anchor, restore_code_scroll};

    #[test]
    fn scrolling_over_either_split_column_updates_one_horizontal_offset() {
        let ctx = egui::Context::default();
        let file = egui::Id::new("file");
        let mut offset = 0.0;
        for (x, delta, modifiers, expected) in [
            (75.0, egui::vec2(-5.0, -3.0), egui::Modifiers::NONE, 5.0),
            (275.0, egui::vec2(0.0, -4.0), egui::Modifiers::SHIFT, 9.0),
            (375.0, egui::vec2(-5.0, 0.0), egui::Modifiers::NONE, 9.0),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 300.0),
                    )),
                    events: vec![
                        egui::Event::PointerMoved(egui::pos2(x, 150.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        offset = super::split_horizontal_scroll(ui, file, 350.0, 200.0);
                        if modifiers == egui::Modifiers::NONE {
                            assert_eq!(ui.input(|i| i.smooth_scroll_delta.y), delta.y);
                        }
                    });
                },
            );
            assert_eq!(offset, expected);
        }
    }

    #[test]
    fn zoom_keeps_the_same_row_and_fraction_at_the_top() {
        let old_row_height = 20.0;
        let new_row_height = 18.0;
        let old_offset = 7.25 * old_row_height;
        let new_offset = preserve_scroll_anchor(old_offset, old_row_height, new_row_height);
        assert!((new_offset / new_row_height - 7.25).abs() < 0.0001);
    }

    #[test]
    fn restoring_scroll_preserves_bottom_and_clamps_after_content_shrinks() {
        for horizontal in [false, true] {
            let ctx = egui::Context::default();
            let mut offset = None;
            for row_count in [100, 100, 100, 10] {
                let mut measured = None;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(400.0, 300.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.spacing_mut().scroll.floating = false;
                            let scroll = if horizontal {
                                egui::ScrollArea::both()
                            } else {
                                egui::ScrollArea::vertical()
                            }
                            .auto_shrink([false, false]);
                            let output =
                                restore_code_scroll(scroll, Some(offset.unwrap_or(10_000.0)))
                                    .show_rows(ui, 16.0, row_count, |ui, range| {
                                        for _ in range {
                                            ui.allocate_space(egui::vec2(800.0, 16.0));
                                        }
                                    });
                            measured = Some((
                                output.state.offset.y,
                                (output.content_size.y - output.inner_rect.height()).max(0.0),
                            ));
                        });
                    },
                );
                let (actual, maximum) = measured.unwrap();
                let expected = offset.unwrap_or(10_000.0).min(maximum);
                assert!(
                    (actual - expected).abs() < 0.01,
                    "horizontal={horizontal}, rows={row_count}, actual={actual}, maximum={maximum}"
                );
                if row_count == 100 {
                    // This valid position exceeds the old spacing-free limit.
                    assert!(actual > 100.0 * 16.0);
                } else {
                    assert!(actual < offset.unwrap());
                }
                offset = Some(actual);
            }
        }
    }

    #[test]
    fn invalid_and_negative_scroll_values_are_safe() {
        assert_eq!(preserve_scroll_anchor(-8.0, 20.0, 18.0), 0.0);
        assert_eq!(preserve_scroll_anchor(f32::NAN, 20.0, 18.0), 0.0);
        assert_eq!(preserve_scroll_anchor(8.0, 0.0, 18.0), 0.0);
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn revision_picker_wraps_inside_a_narrow_workspace() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(210.0, 240.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let right_edge = ui.max_rect().right();
                    ui.horizontal_wrapped(|ui| {
                        let branch =
                            toolbar_picker(ui, "branch", "A long branch name".into(), 0, |_, _| {});
                        let commit =
                            toolbar_picker(ui, "commit", "Working tree".into(), 0, |_, _| {});
                        assert!(commit.rect.top() >= branch.rect.bottom());
                        assert!(commit.rect.right() <= right_edge);
                    });
                });
            },
        );
    }

    #[test]
    fn enter_opens_the_project_from_the_menu() {
        let mut viewer = Viewer::start(
            cli::Options {
                repo: Some("/nonexistent-differ-test-repository".into()),
                target: git::Target::Worktree,
            },
            Settings::default(),
        );
        let (requests, received) = mpsc::channel();
        viewer.requests = requests;
        viewer.repo_input = "/other-differ-test-repository".into();
        let ctx = egui::Context::default();
        let run = |viewer: &mut Viewer, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| project_menu(ui, viewer));
                },
            );
        };
        run(&mut viewer, vec![]);
        let pos = egui::pos2(24.0, 16.0);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        run(
            &mut viewer,
            vec![egui::Event::PointerMoved(pos), click(true)],
        );
        run(&mut viewer, vec![click(false)]);
        ctx.memory_mut(|mem| mem.request_focus(egui::Id::new("project_path")));
        run(
            &mut viewer,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let Request::Reload { repo, .. } = received.try_recv().unwrap() else {
            panic!("Enter should open the entered repository");
        };
        assert_eq!(repo, std::path::Path::new("/other-differ-test-repository"));
    }

    #[test]
    fn staging_is_single_flight_and_stale_completion_does_not_reload() {
        let mut viewer = Viewer::start(
            cli::Options {
                repo: Some("/nonexistent-differ-test-repository".into()),
                target: git::Target::Worktree,
            },
            Settings::default(),
        );
        let (requests, received) = mpsc::channel();
        viewer.requests = requests;
        let file = git::ChangedFile {
            path: "file".into(),
            old_path: "file".into(),
            status: "M".into(),
            untracked: false,
            staged: false,
            stat: None,
        };
        viewer.comparison = Some(Arc::new(Comparison {
            repo: "/nonexistent-differ-test-repository".into(),
            old: "INDEX".into(),
            new: "WORKTREE".into(),
            label: "test".into(),
            working_tree: true,
            files: vec![file.clone()],
        }));
        viewer.toggle_staging(&[0]);
        viewer.toggle_staging(&[0]);
        assert!(viewer.staging_pending);
        assert!(matches!(
            received.try_recv(),
            Ok(Request::ToggleStaging(1, _, _))
        ));
        assert!(received.try_recv().is_err());
        viewer.generation = 1;
        viewer.accept(Event::Staging(0, file.clone(), Ok(())));
        assert!(!viewer.staging_pending);
        assert_eq!(viewer.generation, 1);
        assert!(received.try_recv().is_err());
        viewer.accept(Event::Staging(1, file.clone(), Err("index locked".into())));
        assert_eq!(viewer.staging_error.as_deref(), Some("index locked"));
        assert!(viewer.comparison.is_some());
        viewer.loading = false;
        viewer.accept(Event::Staging(1, file, Ok(())));
        let Request::Refresh(request) = received.try_recv().unwrap() else {
            panic!("staging should refresh without clearing the view");
        };
        assert_eq!(request.follow, Some(("file".into(), true)));
        assert!(viewer.comparison.is_some());
        assert!(!viewer.loading);
    }

    #[test]
    fn changing_selection_discards_all_stale_results_and_resets_view() {
        let mut viewer = Viewer::start(
            cli::Options {
                repo: Some("/nonexistent-differ-test-repository".into()),
                target: git::Target::Worktree,
            },
            Settings::default(),
        );
        viewer.selected = Some(7);
        viewer.cache.insert(7, Err("old file".into()));
        viewer
            .scroll_offsets
            .insert((egui::Id::new(7), false, false), 99.0);
        viewer.pending_scroll = Some(((egui::Id::new(7), false, false), 99.0));
        viewer.reload(Some("refs/heads/main".into()), true);
        assert!(viewer.selected.is_none());
        assert!(viewer.cache.is_empty());
        assert!(viewer.scroll_offsets.is_empty());
        assert!(viewer.pending_scroll.is_none());
        viewer.accept(Event::Comparison(
            0,
            git::Target::Commit("old".into()),
            Err("stale".into()),
        ));
        viewer.accept(Event::History(0, Err("stale history".into())));
        viewer.accept(Event::File(0, 7, Err("stale file".into())));
        assert!(viewer.loading);
        assert!(viewer.error.is_none());
        assert!(viewer.history_error.is_none());
        assert!(viewer.cache.is_empty());
        viewer.accept(Event::Comparison(
            viewer.generation,
            git::Target::Worktree,
            Err("current error".into()),
        ));
        assert!(!viewer.loading);
        assert_eq!(viewer.error.as_deref(), Some("current error"));
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    struct Repo(PathBuf);
    impl Repo {
        fn new() -> Self {
            let id = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let repo = Self(
                std::env::temp_dir().join(format!("differ-refresh-{}-{id}", std::process::id())),
            );
            fs::create_dir_all(&repo.0).unwrap();
            repo.git(&["init", "-q"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo.git(&["config", "user.name", "Test"]);
            repo
        }
        fn git(&self, args: &[&str]) -> String {
            let output = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().into()
        }
        fn write(&self, path: &str, text: &str) {
            fs::write(self.0.join(path), text).unwrap();
        }
        fn commit(&self) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "-qm", "test"]);
        }
        fn request(&self, selected: Option<FileKey>) -> RefreshRequest {
            RefreshRequest {
                generation: 0,
                comparison: Arc::new(git::compare(&self.0, git::Target::Worktree).unwrap()),
                target: git::Target::Worktree,
                selected,
                follow: None,
                source: None,
                limit: 100,
                refs: None,
                load: git::LoadOptions::default(),
            }
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn viewer(c: Arc<Comparison>) -> (Viewer, mpsc::Receiver<Request>) {
        let mut viewer = Viewer::start(
            cli::Options {
                repo: Some(c.repo.clone()),
                target: git::Target::Worktree,
            },
            Settings::default(),
        );
        let (tx, rx) = mpsc::channel();
        viewer.requests = tx;
        // Ignore initial worker messages: these tests drive events explicitly.
        let (_tx, events) = mpsc::channel();
        viewer.events = events;
        viewer.loading = false;
        viewer.comparison = Some(c);
        viewer.selected = Some(0);
        (viewer, rx)
    }

    #[test]
    fn last_project_is_a_default_and_only_changes_after_a_successful_open() {
        let first = Repo::new();
        let second = Repo::new();
        let last = git::normalize_repo(&first.0).unwrap();
        let target = git::Target::Worktree;
        assert_eq!(startup_repo(None, &target, Some(&last)), last);
        assert_eq!(
            startup_repo(Some(".".into()), &target, Some(&last)),
            PathBuf::from(".")
        );
        assert_eq!(
            startup_repo(None, &git::Target::Commit("HEAD".into()), Some(&last)),
            PathBuf::from(".")
        );
        let missing = first.0.join("missing");
        assert_eq!(
            startup_repo(None, &target, Some(&missing)),
            PathBuf::from(".")
        );

        let (mut viewer, _) = viewer(first.request(None).comparison);
        viewer.settings.last_repo = Some(last.clone());
        viewer.accept(Event::Comparison(
            0,
            target.clone(),
            Err("not a repository".into()),
        ));
        assert_eq!(viewer.settings.last_repo.as_ref(), Some(&last));
        assert!(viewer.settings.recent_repos.is_empty());
        let comparison = second.request(None).comparison;
        viewer.accept(Event::Comparison(0, target, Ok(comparison.clone())));
        assert_eq!(viewer.settings.last_repo.as_ref(), Some(&comparison.repo));
        assert_eq!(viewer.settings.recent_repos, vec![comparison.repo.clone()]);
    }

    #[test]
    fn opening_a_recent_or_dropped_project_resets_revision_state() {
        let repo = Repo::new();
        let (mut viewer, requests) = viewer(repo.request(None).comparison);
        viewer.branch_filter = "x".into();
        viewer.commit_filter = "y".into();
        viewer.target = git::Target::Commit("abc".into());
        viewer.history_source = Some("refs/heads/other".into());
        viewer.history_limit = 300;
        let dropped = repo.0.join("file.txt");
        repo.write("file.txt", "x");
        open_project(
            &mut viewer,
            projects::folder_for_drop(&dropped, dropped.is_dir()),
        );
        assert_eq!(viewer.repo, repo.0);
        assert_eq!(viewer.target, git::Target::Worktree);
        assert!(viewer.branch_filter.is_empty() && viewer.commit_filter.is_empty());
        assert!(viewer.history_source.is_none());
        assert_eq!(viewer.history_limit, 100);
        let Request::Reload { repo: opened, .. } = requests.try_recv().unwrap() else {
            panic!("opening a project should reload");
        };
        assert_eq!(opened, repo.0);
    }

    #[test]
    fn staging_refresh_keeps_diff_visible_and_follows_file_with_scroll() {
        let repo = Repo::new();
        repo.write("file", "base\n");
        repo.commit();
        repo.write("file", "staged part\n");
        repo.git(&["add", "file"]);
        repo.write("file", "working part\n");
        let initial = repo.request(Some(("file".into(), false)));
        let (mut viewer, requests) = viewer(initial.comparison.clone());
        viewer.selected = find_file(&initial.comparison, initial.selected.as_ref().unwrap());
        let index = viewer.selected.unwrap();
        viewer.cache.insert(
            index,
            Ok(Arc::new(Prepared::new(
                git::load_file(&initial.comparison, index).unwrap(),
            ))),
        );

        for staged in [true, false] {
            let index = viewer.selected.unwrap();
            let before = viewer.comparison.clone().unwrap();
            let prepared = viewer.cache[&index].as_ref().unwrap().clone();
            let scroll_key = (file_id(&before, index), false, false);
            viewer.scroll_offsets.insert(scroll_key, 75.0);
            viewer.toggle_staging(&[index]);
            let Request::ToggleStaging(generation, path, files) = requests.try_recv().unwrap()
            else {
                panic!("expected staging request");
            };
            git::toggle_staging_files(&path, &files).unwrap();
            viewer.accept(Event::Staging(generation, files[0].clone(), Ok(())));
            assert!(!viewer.loading);
            assert!(Arc::ptr_eq(viewer.comparison.as_ref().unwrap(), &before));
            assert!(Arc::ptr_eq(
                viewer.cache[&index].as_ref().unwrap(),
                &prepared
            ));
            assert_eq!(viewer.scroll_offsets[&scroll_key], 75.0);

            let Request::Refresh(request) = requests.try_recv().unwrap() else {
                panic!("expected background refresh");
            };
            viewer.toggle_staging(&[index]);
            assert!(requests.try_recv().is_err());
            let result = refresh(&request).unwrap();
            viewer.accept(Event::Refreshed(generation, request.selected, Ok(result)));
            assert!(!viewer.staging_in_progress());
            assert_eq!(viewer.selected_key(), Some(("file".into(), staged)));
            let index = viewer.selected.unwrap();
            assert!(viewer.cache[&index].is_ok());
            assert_eq!(
                viewer.pending_scroll,
                Some((
                    (
                        file_id(viewer.comparison.as_ref().unwrap(), index),
                        false,
                        false,
                    ),
                    75.0
                ))
            );
            assert!(!viewer.loading);
        }
    }

    #[test]
    fn hunk_staging_stays_on_the_entry_and_keeps_scroll() {
        let repo = Repo::new();
        let base: String = (1..=12).map(|n| format!("{n}\n")).collect();
        repo.write("file", &base);
        repo.commit();
        repo.write(
            "file",
            &base.replace("2\n", "two\n").replace("11\n", "eleven\n"),
        );
        let initial = repo.request(Some(("file".into(), false)));
        let (mut viewer, requests) = viewer(initial.comparison.clone());
        let prepared = Arc::new(Prepared::new(
            git::load_file(&initial.comparison, 0).unwrap(),
        ));
        viewer.cache.insert(0, Ok(prepared.clone()));
        let scroll_key = (file_id(&initial.comparison, 0), false, false);
        viewer.scroll_offsets.insert(scroll_key, 40.0);
        let blocks = patch::change_blocks(&prepared.diff.rows);
        assert_eq!(blocks.len(), 2);

        viewer.settings.ignore_whitespace = true;
        viewer.stage_hunk(0, &prepared, blocks[0].clone());
        assert!(requests.try_recv().is_err());
        viewer.settings.ignore_whitespace = false;

        viewer.stage_hunk(0, &prepared, blocks[0].clone());
        viewer.stage_hunk(0, &prepared, blocks[1].clone());
        let Request::StageHunk(generation, c, index, shown, block) = requests.try_recv().unwrap()
        else {
            panic!("expected hunk staging request");
        };
        assert!(requests.try_recv().is_err(), "staging is single-flight");
        git::stage_change_block(&c, index, &shown.diff.rows, block).unwrap();
        viewer.accept(Event::HunkStaging(
            generation,
            ("file".into(), false),
            Ok(()),
        ));
        let Request::Refresh(request) = requests.try_recv().unwrap() else {
            panic!("expected background refresh");
        };
        let result = refresh(&request).unwrap();
        viewer.accept(Event::Refreshed(generation, request.selected, Ok(result)));
        assert_eq!(viewer.selected_key(), Some(("file".into(), false)));
        assert!(!viewer.staging_in_progress());
        let c = viewer.comparison.clone().unwrap();
        let index = viewer.selected.unwrap();
        assert_eq!(
            viewer.pending_scroll,
            Some(((file_id(&c, index), false, false), 40.0))
        );
        assert_eq!(repo.git(&["diff", "--cached", "--numstat"]), "1\t1\tfile");
    }

    #[test]
    fn revision_filters_survive_refresh_and_loading_older_history() {
        let repo = Repo::new();
        repo.write("file", "first");
        repo.commit();
        let older = repo.git(&["rev-parse", "HEAD"]);
        repo.write("file", "second");
        repo.commit();
        repo.write("file", "working change");
        let request = repo.request(Some(("file".into(), false)));
        let (mut viewer, _) = viewer(request.comparison.clone());
        let target = viewer.target.clone();
        let selected = viewer.selected_key();
        viewer.branch_filter = "NO MATCH".into();
        viewer.commit_filter = older.to_uppercase();
        viewer.file_filter = "FILE".into();
        let query = view::fold_filter_text(&viewer.commit_filter);
        let matching = |history: &History| {
            history
                .commits
                .iter()
                .filter(|c| view::filter_matches(&query, &[&c.id, &c.short_id, &c.subject]))
                .count()
        };
        let first = read_history(&repo.0, None, 1).unwrap();
        assert!(first.has_more);
        assert_eq!(matching(&first), 0);
        viewer.history = Some(first);
        // Typing and refresh must leave the chosen comparison intact.
        assert_eq!(viewer.target, target);
        assert_eq!(viewer.selected_key(), selected);
        viewer.accept_refresh(
            viewer.generation,
            request.selected.clone(),
            Ok(refresh(&request).unwrap()),
        );
        assert_eq!(viewer.target, target);
        assert_eq!(viewer.selected_key(), selected);
        assert_eq!(viewer.branch_filter, "NO MATCH");
        assert_eq!(viewer.commit_filter, older.to_uppercase());
        assert_eq!(viewer.file_filter, "FILE");
        viewer.history_limit = 2;
        viewer.reload(None, false);
        viewer.accept(Event::History(
            viewer.generation,
            read_history(&repo.0, None, 2),
        ));
        assert_eq!(viewer.branch_filter, "NO MATCH");
        assert_eq!(viewer.commit_filter, older.to_uppercase());
        assert_eq!(matching(viewer.history.as_ref().unwrap()), 1);
        assert!(!viewer.history.as_ref().unwrap().has_more);
    }

    #[test]
    fn external_edits_refresh_even_when_status_does_not_change() {
        let repo = Repo::new();
        repo.write("file", "base\n");
        repo.commit();
        repo.write("file", "one\n");
        let mut request = repo.request(Some(("file".into(), false)));
        let first = refresh(&request).unwrap();
        request.refs = Some(first.refs);
        repo.write("file", "two\n");
        repo.write(".gitignore", "ignored\n");
        repo.write("ignored", "ignored");
        repo.write("added", "new");
        let second = refresh(&request).unwrap();
        assert!(second.history.is_none());
        assert!(
            second
                .selected
                .as_ref()
                .unwrap()
                .1
                .diff
                .rows
                .iter()
                .any(|line| line.text == "two")
        );
        assert!(
            !second
                .comparison
                .files
                .iter()
                .any(|file| file.path == PathBuf::from("ignored"))
        );
        assert!(
            second
                .comparison
                .files
                .iter()
                .any(|file| file.path == PathBuf::from("added"))
        );
        repo.git(&["add", "file"]);
        let staged = refresh(&request).unwrap();
        assert!(staged.comparison.files[staged.selected.unwrap().0].staged);
        repo.git(&["restore", "--staged", "file"]);
        fs::remove_file(repo.0.join("file")).unwrap();
        let deleted = refresh(&request).unwrap();
        assert_eq!(
            deleted.comparison.files[deleted.selected.unwrap().0].status,
            "D"
        );
        repo.git(&["restore", "file"]);
        assert!(refresh(&request).unwrap().selected.is_none());
        repo.git(&["mv", "file", "renamed"]);
        assert!(
            refresh(&request)
                .unwrap()
                .comparison
                .files
                .iter()
                .any(|f| f.path == PathBuf::from("renamed") && f.staged)
        );
    }

    #[test]
    fn refs_refresh_tracks_checkout_but_keeps_explicit_history_and_commits_fixed() {
        let repo = Repo::new();
        let empty = refresh(&repo.request(None)).unwrap();
        assert!(empty.history.unwrap().unwrap().commits.is_empty());
        repo.write("file", "base");
        repo.commit();
        let main = repo.git(&["symbolic-ref", "--short", "HEAD"]);
        let id = repo.git(&["rev-parse", "HEAD"]);
        let mut request = repo.request(None);
        request.refs = Some(refresh(&request).unwrap().refs);
        repo.git(&["checkout", "-qb", "other"]);
        repo.write("file", "next");
        repo.commit();
        let next = refresh(&request).unwrap();
        assert_eq!(next.history.unwrap().unwrap().source, "refs/heads/other");
        request.source = Some(format!("refs/heads/{main}"));
        assert_eq!(
            refresh(&request).unwrap().history.unwrap().unwrap().commits[0].id,
            id
        );
        request.target = git::Target::Commit(id.clone());
        request.comparison = Arc::new(git::compare(&repo.0, request.target.clone()).unwrap());
        request.selected = Some(("file".into(), false));
        assert_eq!(refresh(&request).unwrap().comparison.new, id);
        repo.git(&["branch", "-D", &main]);
        let deleted = refresh(&request).unwrap();
        assert!(deleted.history.unwrap().is_err());
        assert_eq!(deleted.comparison.new, id);
        request.source = None;
        repo.git(&["checkout", "-q", "--detach"]);
        assert!(
            refresh(&request)
                .unwrap()
                .history
                .unwrap()
                .unwrap()
                .branches
                .current
                .is_none()
        );
    }

    #[test]
    fn focus_scheduler_is_single_flight_and_defers_to_staging() {
        let repo = Repo::new();
        let (mut viewer, requests) = viewer(repo.request(None).comparison);
        viewer.selected = None;
        let now = Instant::now();
        viewer.schedule_refresh(false, now);
        assert!(requests.try_recv().is_err());
        viewer.schedule_refresh(true, now);
        assert!(matches!(requests.try_recv(), Ok(Request::Refresh(_))));
        viewer.schedule_refresh(true, now + Duration::from_secs(4));
        assert!(requests.try_recv().is_err());
        viewer.refresh_pending = false;
        viewer.staging_pending = true;
        viewer.schedule_refresh(true, now + Duration::from_secs(5));
        assert!(requests.try_recv().is_err());
        viewer.staging_pending = false;
        viewer.schedule_refresh(false, now + Duration::from_secs(6));
        viewer.next_refresh = now + Duration::from_secs(100);
        viewer.schedule_refresh(true, now + Duration::from_secs(7));
        assert!(matches!(requests.try_recv(), Ok(Request::Refresh(_))));
    }

    #[test]
    fn refresh_preserves_selection_scroll_and_rejects_obsolete_results() {
        let repo = Repo::new();
        repo.write("file", "base");
        repo.commit();
        repo.write("file", "changed");
        let request = repo.request(Some(("file".into(), false)));
        let (mut viewer, requests) = viewer(request.comparison.clone());
        let scroll_key = (file_id(&request.comparison, 0), false, false);
        viewer.scroll_offsets.insert(scroll_key, 75.0);
        repo.write("aaa", "new");
        viewer.accept_refresh(0, request.selected.clone(), Ok(refresh(&request).unwrap()));
        assert_eq!(viewer.selected_key(), request.selected);
        assert_eq!(viewer.selected, Some(1));
        assert_eq!(viewer.pending_scroll, Some((scroll_key, 75.0)));
        let generation = viewer.generation;
        viewer.accept_refresh(0, request.selected.clone(), Err("stale".into()));
        assert!(viewer.refresh_error.is_none());
        viewer.accept_refresh(
            generation,
            Some(("other".into(), false)),
            Err("stale selection".into()),
        );
        assert!(viewer.refresh_error.is_none());
        viewer.accept_refresh(
            generation,
            request.selected.clone(),
            Err("unavailable".into()),
        );
        assert_eq!(viewer.refresh_error.as_deref(), Some("unavailable"));
        assert!(viewer.comparison.is_some());
        viewer.toggle_staging(&[1]);
        assert!(requests.try_recv().is_err());
        viewer.accept_refresh(
            generation,
            request.selected.clone(),
            Ok(refresh(&request).unwrap()),
        );
        assert!(viewer.refresh_error.is_none());
        repo.git(&["add", "file"]);
        let generation = viewer.generation;
        viewer.accept_refresh(
            generation,
            request.selected.clone(),
            Ok(refresh(&request).unwrap()),
        );
        assert_eq!(viewer.selected_key(), Some(("file".into(), true)));
        assert_eq!(viewer.pending_scroll.unwrap().1, 75.0);
    }

    #[test]
    fn staging_advances_to_the_next_file_in_the_same_section() {
        let repo = Repo::new();
        for name in ["a", "b", "c"] {
            repo.write(name, "base");
        }
        repo.commit();
        for name in ["a", "b", "c"] {
            repo.write(name, "changed");
        }
        let initial = repo.request(None);
        let (mut viewer, requests) = viewer(initial.comparison.clone());
        viewer.selected = find_file(&initial.comparison, &("b".into(), false));
        for expected in ["c", "a"] {
            viewer.toggle_staging(&[viewer.selected.unwrap()]);
            let Request::ToggleStaging(generation, path, files) = requests.try_recv().unwrap()
            else {
                panic!("expected staging request");
            };
            git::toggle_staging_files(&path, &files).unwrap();
            viewer.accept(Event::Staging(generation, files[0].clone(), Ok(())));
            let Request::Refresh(request) = requests.try_recv().unwrap() else {
                panic!("expected background refresh");
            };
            let result = refresh(&request).unwrap();
            viewer.accept(Event::Refreshed(generation, request.selected, Ok(result)));
            assert_eq!(viewer.selected_key(), Some((expected.into(), false)));
        }
        // The last unstaged file falls back to following it into Staged.
        viewer.toggle_staging(&[viewer.selected.unwrap()]);
        let Request::ToggleStaging(generation, path, files) = requests.try_recv().unwrap() else {
            panic!("expected staging request");
        };
        git::toggle_staging_files(&path, &files).unwrap();
        viewer.accept(Event::Staging(generation, files[0].clone(), Ok(())));
        let Request::Refresh(request) = requests.try_recv().unwrap() else {
            panic!("expected background refresh");
        };
        let result = refresh(&request).unwrap();
        viewer.accept(Event::Refreshed(generation, request.selected, Ok(result)));
        assert_eq!(viewer.selected_key(), Some(("a".into(), true)));
    }

    #[test]
    fn loading_a_comparison_selects_the_first_file_in_sidebar_order() {
        let repo = Repo::new();
        repo.write("z", "base");
        fs::create_dir_all(repo.0.join("dir")).unwrap();
        repo.write("dir/file", "base");
        repo.commit();
        repo.write("z", "changed");
        repo.write("dir/file", "changed");
        let c = repo.request(None).comparison;
        let (mut viewer, _) = viewer(c.clone());
        viewer.selected = None;
        viewer.accept(Event::Comparison(0, git::Target::Worktree, Ok(c)));
        assert_eq!(viewer.selected_key(), Some(("dir/file".into(), false)));
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn header_toolbar_and_toasts_render_at_any_width() {
        let mut viewer = Viewer::start(
            cli::Options {
                repo: Some("/nonexistent-differ-test-repository".into()),
                target: git::Target::Worktree,
            },
            Settings::default(),
        );
        let (requests, _received) = mpsc::channel();
        viewer.requests = requests;
        let file = git::ChangedFile {
            path: "src/deep/file.rs".into(),
            old_path: "src/deep/file.rs".into(),
            status: "M".into(),
            untracked: false,
            staged: true,
            stat: None,
        };
        let c = Arc::new(Comparison {
            repo: "/nonexistent-differ-test-repository".into(),
            old: "INDEX".into(),
            new: "WORKTREE".into(),
            label: "test".into(),
            working_tree: true,
            files: vec![file],
        });
        viewer.comparison = Some(c.clone());
        viewer.selected = Some(0);
        let prepared = Arc::new(Prepared::new(FileDiff {
            rows: vec![git::DiffLine {
                old: None,
                new: Some(1),
                text: "added".into(),
                kind: LineKind::Added,
            }],
            summary: None,
        }));
        viewer.cache.insert(0, Ok(prepared));
        viewer.toasts.info("Copied path");
        viewer.refresh_error = Some("offline".into());
        let ctx = egui::Context::default();
        for width in [260.0, 1400.0, 1400.0] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::top("toolbar").show(ctx, |ui| toolbar(ui, &mut viewer));
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let result = viewer.cache.get(&0).cloned();
                        diff_header(ui, &mut viewer, &c, 0, result.as_ref());
                    });
                    let error = viewer.refresh_error.clone();
                    viewer.toasts.sync("refresh", error, None);
                    assert!(viewer.toasts.show(ctx).is_empty());
                },
            );
        }
        assert_eq!(
            viewer.comparison_line().as_deref(),
            Some("HEAD → Working tree")
        );
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    fn diff(lines: &[(LineKind, &str)]) -> FileDiff {
        FileDiff {
            rows: lines
                .iter()
                .map(|(kind, text)| git::DiffLine {
                    old: None,
                    new: None,
                    text: (*text).into(),
                    kind: *kind,
                })
                .collect(),
            summary: None,
        }
    }

    fn gapped() -> Arc<Prepared> {
        let mut lines = vec![(LineKind::Context, "fn context() {"); 1];
        lines.extend(vec![(LineKind::Context, "    same();"); 60]);
        lines.push((LineKind::Removed, "    let value = 1;"));
        lines.push((LineKind::Added, "    let value = 2;\tdone"));
        lines.extend(vec![(LineKind::Context, "    tail();"); 60]);
        Arc::new(Prepared::new(diff(&lines)))
    }

    #[test]
    fn code_job_expands_tabs_and_marks_syntax_and_changed_words() {
        let red = egui::Color32::RED;
        let syntax = [
            highlight::Span {
                end: 3,
                dark: red,
                light: egui::Color32::BLUE,
            },
            highlight::Span {
                end: 8,
                dark: egui::Color32::GREEN,
                light: egui::Color32::GREEN,
            },
        ];
        let strong = egui::Color32::YELLOW;
        let job = code_job(
            "let\tx = 1",
            &syntax,
            &[4..5],
            egui::FontId::monospace(13.0),
            egui::Color32::WHITE,
            strong,
            true,
            None,
        );
        assert_eq!(job.text, "let    x = 1");
        let sections: Vec<_> = job
            .sections
            .iter()
            .map(|s| {
                (
                    &job.text[s.byte_range.clone()],
                    s.format.color,
                    s.format.background == strong,
                )
            })
            .collect();
        assert_eq!(
            sections,
            vec![
                ("let", red, false),
                ("    ", egui::Color32::GREEN, false),
                ("x", egui::Color32::GREEN, true),
                (" = ", egui::Color32::GREEN, false),
                ("1", egui::Color32::WHITE, false),
            ]
        );
        assert!(job.wrap.max_width.is_infinite());
    }

    #[test]
    fn soft_wrapping_matches_the_precomputed_visual_line_count() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for zoom in [0.5, 1.0, 1.7] {
                    let font = egui::FontId::monospace(13.0 * zoom);
                    let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
                    for (text, chars) in [
                        ("x".repeat(25), 8),
                        ("\tfn wrapped(a, b) { a + b }".to_owned(), 7),
                        ("short".to_owned(), 40),
                        (String::new(), 3),
                        ("y".repeat(24), 8),
                    ] {
                        let wrap = Wrap {
                            max_width: (chars as f32 + 0.5) * glyph,
                            line_height: 16.0 * zoom,
                        };
                        let job = code_job(
                            &text,
                            &[],
                            &[],
                            font.clone(),
                            egui::Color32::WHITE,
                            egui::Color32::WHITE,
                            true,
                            Some(wrap),
                        );
                        let galley = ui.painter().layout_job(job);
                        let lines = view::visual_lines(view::display_width(&text), chars);
                        assert_eq!(galley.rows.len(), lines, "{text:?} at zoom {zoom}");
                        if !text.is_empty() {
                            let height = lines as f32 * 16.0 * zoom;
                            // egui rounds each text row to whole pixels.
                            assert!((galley.size().y - height).abs() <= lines as f32, "{text:?}");
                        }
                    }
                }
            });
        });
    }

    #[test]
    fn gutter_fits_line_numbers_and_keeps_markers_aligned() {
        let glyph = 8.0;
        for digits in 1..=6 {
            let inline = gutter(1000.0, true, glyph, digits);
            let numbers = digits as f32 * glyph;
            // Both number columns fit their digits without overlapping.
            assert!(inline.old_right >= numbers);
            assert!(inline.new_right - inline.old_right >= numbers + glyph);
            // The marker follows the numbers and the text follows the marker.
            assert!(inline.marker >= inline.new_right);
            assert!(inline.width >= inline.marker + 2.0 * glyph);
            assert_eq!(gutter_width(1000.0, true, glyph, digits), inline.width);

            let split = gutter(1000.0, false, glyph, digits);
            assert!(split.new_right >= numbers);
            assert!(split.marker >= split.new_right);
            assert!(split.width >= split.marker + 2.0 * glyph);
        }
        // Wider numbers widen the gutter; tiny files get a narrow one.
        assert!(gutter(1000.0, true, glyph, 2).width < gutter(1000.0, true, glyph, 5).width);
        assert!(gutter(1000.0, true, glyph, 3).width < 120.0);
        // Side by side never takes more than 60% of a narrow column.
        let narrow = gutter(40.0, false, glyph, 5);
        assert!(narrow.width <= 24.0 + f32::EPSILON);
        assert!(narrow.marker <= narrow.width && narrow.new_right <= narrow.marker);
    }

    #[test]
    fn toolbar_pickers_grow_with_the_toolbar() {
        assert_eq!(picker_max_width(300.0), 132.0);
        assert_eq!(picker_max_width(1000.0), 300.0);
        assert!(picker_max_width(2000.0) > picker_max_width(1000.0));
        // Never wider than the row itself.
        assert_eq!(picker_max_width(100.0), 100.0);
        assert_eq!(picker_max_width(0.0), 0.0);
    }

    #[test]
    fn wrapped_row_positions_round_trip() {
        let offsets = [0, 1, 4, 5];
        for row in 0..3 {
            let top = code_row_top(row, 16.0, 3.0, Some(&offsets));
            assert_eq!(code_row_at(top, 16.0, 3.0, Some(&offsets)), row);
            assert_eq!(code_row_at(top + 15.0, 16.0, 3.0, Some(&offsets)), row);
        }
        assert_eq!(code_row_top(2, 16.0, 3.0, Some(&offsets)), 4.0 * 16.0 + 6.0);
        assert_eq!(code_row_at(1e9, 16.0, 3.0, Some(&offsets)), 3);
        assert_eq!(code_row_at(38.0, 16.0, 3.0, None), 2);
        assert_eq!(code_row_at(f32::NAN, 16.0, 3.0, None), 0);
    }

    #[test]
    fn revealing_gap_lines_rebuilds_only_that_files_layouts() {
        let (mut viewer, _requests) = {
            let c = Arc::new(Comparison {
                repo: "/repo".into(),
                old: String::new(),
                new: String::new(),
                label: String::new(),
                working_tree: true,
                files: Vec::new(),
            });
            let mut viewer = Viewer::start(
                cli::Options {
                    repo: Some(c.repo.clone()),
                    target: git::Target::Worktree,
                },
                Settings::default(),
            );
            let (tx, rx) = mpsc::channel();
            viewer.requests = tx;
            viewer.comparison = Some(c);
            (viewer, rx)
        };
        let prepared = gapped();
        let file = egui::Id::new("file");
        assert!(viewer.expanded_layout(file, &prepared, false).is_none());
        let rows = &prepared.layouts[0];
        let gap = rows.iter().position(|r| r.gap.is_some()).unwrap();
        let hidden = view::gap_lines(rows, gap, prepared.diff.rows.len());
        assert_eq!(hidden, 0..58);
        viewer.reveal_lines(file, &prepared, hidden.end - GAP_STEP..hidden.end);
        for split in [false, true] {
            let expanded = viewer.expanded_layout(file, &prepared, split).unwrap();
            assert_eq!(
                expanded.len(),
                prepared.layouts[usize::from(split)].len() + 20
            );
            assert_eq!(expanded[gap].gap, Some(38));
        }
        // A reloaded diff starts collapsed again.
        let reloaded = gapped();
        assert!(viewer.expanded_layout(file, &reloaded, false).is_none());
        viewer.reveal_lines(file, &reloaded, 0..58);
        assert_eq!(
            viewer.expanded_layout(file, &reloaded, false).unwrap()[0].left,
            Some(0)
        );
        let generation = viewer.generation;
        viewer.cache.insert(0, Ok(reloaded));
        viewer.reload_files();
        assert!(viewer.generation > generation);
        assert!(viewer.cache.is_empty() && viewer.expansions.is_empty());
    }

    #[test]
    fn decorations_combine_word_diff_and_syntax() {
        let prepared = gapped();
        prepared.decorate(std::path::Path::new("lib.rs"));
        let decorations = prepared.decorations.get().unwrap();
        let old = std::ops::Range { start: 16, end: 17 };
        assert_eq!(decorations.emphasis.get(&61), Some(&vec![old.clone()]));
        assert_eq!(decorations.emphasis.get(&62), Some(&vec![old, 18..23]));
        assert!(decorations.syntax[62].len() > 2);
        assert_eq!(
            view::function_context(&prepared.diff.rows, &prepared.functions, 58),
            Some("fn context() {")
        );
    }

    #[test]
    fn code_rows_render_in_every_mode_without_panicking() {
        let prepared = gapped();
        prepared.decorate(std::path::Path::new("lib.rs"));
        let ctx = egui::Context::default();
        for (split, wrap) in [(false, false), (true, false), (false, true), (true, true)] {
            let rows = &prepared.layouts[usize::from(split)];
            let hunks = HunkButtons {
                staged: split,
                whole_file: false,
                unavailable: wrap.then_some("disabled"),
                current: keys::change_block_starts(rows, &prepared.diff)
                    .first()
                    .copied(),
                clicked: std::cell::Cell::new(None),
            };
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300.0, 300.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let scroll = egui::ScrollArea::vertical();
                        if wrap {
                            let offsets = view::wrapped_offsets(rows, &prepared.line_widths, 8);
                            let geometry = Wrap {
                                max_width: 64.0,
                                line_height: 16.0,
                            };
                            scroll.show_viewport(ui, |ui, viewport| {
                                render_wrapped_rows(
                                    ui,
                                    viewport,
                                    rows,
                                    &offsets,
                                    split,
                                    140.0,
                                    &prepared,
                                    1.0,
                                    geometry,
                                    Some(&hunks),
                                )
                            });
                        } else {
                            scroll.show_rows(ui, 16.0, rows.len(), |ui, range| {
                                render_code_rows(
                                    ui,
                                    range,
                                    rows,
                                    split,
                                    140.0,
                                    16.0,
                                    &prepared,
                                    0.0,
                                    1.0,
                                    Some(&hunks),
                                )
                            });
                        }
                    });
                },
            );
        }
    }
}
