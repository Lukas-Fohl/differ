mod cursor;
mod garden;
mod highlight;
mod keys;
mod loader;
mod settings;
mod sidebar;
mod theme;
mod toast;
#[cfg(test)]
mod ui_tests;
mod vim;
mod visual;

use cursor::Sideways;
use differ::{
    actions, cli,
    git::{self, Comparison, FileDiff, LineKind},
    labels, overview, patch, projects, view, worddiff,
};
use eframe::egui;
use settings::Settings;
use sidebar::Tree;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};
use theme::{install_fonts, status_color};
use vim::Pane;

struct Prepared {
    diff: FileDiff,
    layouts: [Vec<view::DisplayRow>; 4],
    /// Displayed width in characters of every diff line, for soft wrapping.
    line_widths: Vec<usize>,
    /// Lines usable as `@@ … @@ fn name` context on gap rows.
    functions: Vec<usize>,
    /// Digits of the largest line number, to size the line-number gutter.
    number_digits: usize,
    /// Changed words of paired lines.
    emphasis: worddiff::Emphasis,
    /// Syntax colours, filled in from the top on another thread; one entry
    /// per [`highlight::PART_LINES`] lines.
    syntax: Vec<OnceLock<highlight::LineSpans>>,
    decorating: AtomicBool,
}

/// The running window's context, so that worker threads can wake the UI. It
/// only draws when something happens. Unset in tests.
static UI: OnceLock<egui::Context> = OnceLock::new();

fn wake_ui() {
    if let Some(ctx) = UI.get() {
        ctx.request_repaint();
    }
}

/// Sends results to the UI thread and wakes it.
#[derive(Clone)]
struct Events(mpsc::Sender<Event>);

impl Events {
    fn send(&self, event: Event) {
        if self.0.send(event).is_ok() {
            wake_ui();
        }
    }
}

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
        let emphasis = worddiff::emphasis(&diff.rows);
        let syntax = diff
            .rows
            .chunks(highlight::PART_LINES)
            .map(|_| OnceLock::new())
            .collect();
        Self {
            diff,
            layouts,
            line_widths,
            functions,
            number_digits,
            emphasis,
            syntax,
            decorating: AtomicBool::new(false),
        }
    }

    /// Syntax colours of a diff line, once known.
    fn line_syntax(&self, line: usize) -> &[highlight::Span] {
        self.syntax
            .get(line / highlight::PART_LINES)
            .and_then(OnceLock::get)
            .and_then(|part| part.get(line % highlight::PART_LINES))
            .map_or(&[], Vec::as_slice)
    }

    /// Compute syntax colours on the calling thread.
    #[cfg(test)]
    fn decorate(&self, path: &std::path::Path) {
        self.decorating.store(true, Ordering::Relaxed);
        highlight::highlight_parts(path, &self.diff.rows, &mut |part, spans| {
            let _ = self.syntax[part].set(spans);
            true
        });
    }

    /// Compute syntax colours on a background thread unless that is already
    /// under way. The work stops early once nothing else holds this file. The
    /// returned channel yields once the first lines are done, and closes when
    /// there is nothing to wait for.
    fn decorate_in_background(self: &Arc<Self>, path: &std::path::Path) -> mpsc::Receiver<()> {
        let (ready, first_part) = mpsc::channel();
        if self.decorating.swap(true, Ordering::Relaxed) {
            return first_part;
        }
        let prepared = self.clone();
        let path = path.to_owned();
        thread::spawn(move || {
            highlight::highlight_parts(&path, &prepared.diff.rows, &mut |part, spans| {
                let _ = prepared.syntax[part].set(spans);
                if part == 0 {
                    let _ = ready.send(());
                }
                wake_ui();
                Arc::strong_count(&prepared) > 1
            });
        });
        first_part
    }
}

/// Old and new number of a line, and a hash of its text.
type LineEnd = (Option<usize>, Option<usize>, u64);

/// Changes-mode layouts with some collapsed lines revealed, for one file.
struct Expansion {
    prepared: std::sync::Weak<Prepared>,
    revealed: Vec<std::ops::Range<usize>>,
    /// First and last line of each, to find them again in a new diff.
    ends: Vec<[LineEnd; 2]>,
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
    find_exact(c, key).or_else(|| c.files.iter().position(|file| file.path == key.0))
}
fn find_exact(c: &Comparison, key: &FileKey) -> Option<usize> {
    c.files
        .iter()
        .position(|file| file.staged == key.1 && file.path == key.0)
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
    /// The entry to select after staging; it is loaded instead of `follow`.
    advance_to: Option<FileKey>,
    /// State of the repository when `comparison` was read. Unchanged files
    /// keep their line counts.
    snapshot: Option<Arc<git::Snapshot>>,
    /// Do the whole refresh even if the snapshot has not changed.
    force: bool,
    load: git::LoadOptions,
}
struct RefreshResult {
    comparison: Arc<Comparison>,
    selected: Option<(usize, Arc<Prepared>)>,
    refs: Vec<u8>,
    history: Option<Result<History, String>>,
    branches_on_history_error: Option<git::Branches>,
    snapshot: Arc<git::Snapshot>,
}

/// What the UI is showing, for the worker while it watches for changes.
#[derive(Default)]
struct Watch {
    focused: AtomicBool,
    selected: Mutex<Option<FileKey>>,
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// Refresh now, and when nothing has changed keep looking once per interval,
/// so an idle window neither draws nor wakes. Gives up (sending `Unchanged`)
/// when the window loses focus, a full refresh is due or the request is
/// outdated. Returns a request that arrived in the meantime.
fn watch(
    mut request: RefreshRequest,
    watch: &Watch,
    latest_generation: &AtomicU64,
    requests: &mpsc::Receiver<Request>,
    events: &Events,
) -> Option<Request> {
    let generation = request.generation;
    let until = Instant::now() + FULL_REFRESH_INTERVAL;
    loop {
        if let Some(result) = refresh_if_changed(&request).transpose() {
            events.send(Event::Refreshed(generation, request.selected, result));
            return None;
        }
        request.force = false;
        let next = match requests.recv_timeout(REFRESH_INTERVAL) {
            Ok(next) => Some(next),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        };
        if next.is_some()
            || !watch.focused.load(Ordering::Relaxed)
            || latest_generation.load(Ordering::Relaxed) != generation
            || Instant::now() >= until
        {
            events.send(Event::Unchanged(generation));
            return next;
        }
        // Read the file on screen now, not the one from when this began.
        if let Ok(selected) = watch.selected.lock() {
            request.selected = selected.clone();
        }
    }
}

/// Look for changes and read them; `None` if there are none.
fn refresh_if_changed(request: &RefreshRequest) -> Result<Option<RefreshResult>, String> {
    let working_tree = matches!(request.target, git::Target::Worktree);
    // Taken before anything is read, so a later edit shows in the next one.
    let snapshot = Arc::new(git::snapshot(&request.comparison.repo, working_tree)?);
    let unchanged = !request.force
        && request.follow.is_none()
        && request.refs.as_ref() == Some(&snapshot.refs)
        && request.snapshot.as_ref() == Some(&snapshot);
    if unchanged {
        return Ok(None);
    }
    let repo = &request.comparison.repo;
    let refs = snapshot.refs.clone();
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
        let known = request
            .snapshot
            .as_deref()
            .filter(|_| working_tree && !request.force)
            .map(|before| git::Known {
                comparison: &request.comparison,
                before,
                now: &snapshot,
            });
        Arc::new(git::compare_root(
            repo.clone(),
            request.target.clone(),
            known,
        )?)
    };
    let selected = request
        .advance_to
        .as_ref()
        .and_then(|key| find_exact(&comparison, key))
        .or_else(|| {
            let key = request.follow.as_ref().or(request.selected.as_ref())?;
            find_file(&comparison, key)
        })
        .map(|index| {
            git::load_file_with(&comparison, index, request.load)
                .map(|diff| (index, Arc::new(Prepared::new(diff))))
        })
        .transpose()?;
    Ok(Some(RefreshResult {
        comparison,
        selected,
        refs,
        history,
        branches_on_history_error,
        snapshot,
    }))
}

enum Event {
    Refreshed(u64, Option<FileKey>, Result<RefreshResult, String>),
    /// A refresh found nothing new.
    Unchanged(u64),
    Staging(u64, git::ChangedFile, Result<(), String>),
    /// A change block was staged or unstaged; the file entry to follow.
    HunkStaging(u64, FileKey, Result<(), String>),
    Comparison(u64, git::Target, Result<Arc<Comparison>, String>),
    History(u64, Result<History, String>),
    File(u64, usize, Result<Arc<Prepared>, String>),
    /// A file request was dropped in favour of newer ones.
    FileSkipped(u64, usize),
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
    /// File diffs to load, apart from `requests` so neither waits for the other.
    loads: mpsc::Sender<loader::Load>,
    /// Tells the worker what is on screen while it watches for changes.
    on_screen: Arc<Watch>,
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
    /// Repository state the current comparison was read from.
    snapshot: Option<Arc<git::Snapshot>>,
    /// When to refresh in full again, to catch what snapshots cannot see.
    next_full_refresh: Instant,
    /// The selected file last requested, while it is being loaded.
    urgent: Option<usize>,
    /// The selection (and generation) whose neighbours have been requested.
    prefetched: Option<(u64, usize)>,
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
    /// Focused pane and unfinished keyboard command.
    vim: vim::Vim,
    /// Cursor motions to apply to the diff when it is drawn this frame.
    motions: Vec<cursor::Motion>,
    sideways: Option<cursor::Sideways>,
    /// Reveal the fold under the cursor (`zo`).
    unfold: bool,
    /// Copy this many lines from the cursor on (`yy`), or none for 0.
    copy_lines: usize,
    /// Text being selected with `v` or `V`, and the key pressed to change that.
    visual: Option<visual::Visual>,
    visual_key: Option<visual::Key>,
    /// Character last clicked or left visual mode on.
    column: Option<visual::Mark>,
    /// The file and row last clicked. The cursor stays on it although the edge
    /// of the view may cut it off.
    clicked: Option<(egui::Id, usize)>,
    /// Scroll the code sideways to here in the next frame.
    scroll_to_column: Option<f32>,
    /// The user selected another file while the last staging was running.
    moved_on: bool,
    /// How far to scroll the shortcut list this frame.
    help_scroll: f32,
    /// The diff cursor of each file it was moved in.
    cursors: HashMap<egui::Id, cursor::Cursor>,
    /// The file and diff a change block was staged from by key: the cursor
    /// goes on to the next change once the new diff is there.
    staged_from: Option<(egui::Id, std::sync::Weak<Prepared>)>,
    /// Horizontal offset and viewport height of the code last shown.
    code_scroll_x: f32,
    code_height: f32,
    /// A key pressed on the current change block: stage, copy or open it.
    hunk_key: Option<HunkAction>,
    advance_to: Option<FileKey>,
    toasts: toast::Toasts,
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
        self.urgent = None;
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
            ends: Vec::new(),
            layouts: [Arc::default(), Arc::default()],
        });
        if !entry.prepared.ptr_eq(&current) {
            entry.prepared = current;
            entry.revealed.clear();
        }
        view::reveal(&mut entry.revealed, lines);
        let rows = &prepared.diff.rows;
        let end = |line: usize| {
            let shown = &rows[line.min(rows.len() - 1)];
            (shown.old, shown.new, cursor::text_hash(rows, line))
        };
        entry.ends = entry
            .revealed
            .iter()
            .map(|lines| [end(lines.start), end(lines.end.saturating_sub(1))])
            .collect();
        entry.layouts = [false, true].map(|split| {
            Arc::new(view::display_rows_revealed(
                &prepared.diff.rows,
                split,
                false,
                &entry.revealed,
            ))
        });
    }

    /// Keep lines revealed when the file was read again.
    fn carry_revealed(&mut self, file: egui::Id, prepared: &Arc<Prepared>) {
        let Some(entry) = self.expansions.get(&file) else {
            return;
        };
        if entry.prepared.ptr_eq(&Arc::downgrade(prepared)) {
            return;
        }
        let rows = &prepared.diff.rows;
        let mut carried = Vec::new();
        for ends in &entry.ends {
            // An edit leaves the old line numbers alone, staging the new ones.
            let find = |old: bool| {
                let number = |end: &LineEnd| if old { end.0 } else { end.1 };
                let (first, last) = (number(&ends[0])?, number(&ends[1])?);
                let at = |line: &git::DiffLine| if old { line.old } else { line.new };
                let start = rows.iter().position(|line| at(line) >= Some(first))?;
                let end = rows
                    .iter()
                    .rposition(|line| at(line).is_some_and(|n| n <= last))?;
                let same = usize::from(cursor::text_hash(rows, start) == ends[0].2)
                    + usize::from(cursor::text_hash(rows, end) == ends[1].2);
                (same > 0 && start <= end).then_some((same, start..end + 1))
            };
            let found = match (find(true), find(false)) {
                (Some(old), Some(new)) if new.0 > old.0 => Some(new),
                (old, new) => old.or(new),
            };
            carried.extend(found.map(|(_, lines)| lines));
        }
        self.expansions.remove(&file);
        for lines in carried {
            self.reveal_lines(file, prepared, lines);
        }
    }

    /// Find the ends of a selection again when the file was read again. Lines
    /// that would now be folded are revealed, as a fold is selected whole.
    fn follow_selection(&mut self, file: egui::Id, staged: bool, prepared: &Arc<Prepared>) {
        if let Some(mark) = self.column.as_mut().filter(|mark| mark.file == file) {
            mark.line.follow(prepared, staged);
        }
        let Some(visual) = &mut self.visual else {
            return;
        };
        if visual.anchor.diff.ptr_eq(&Arc::downgrade(prepared)) {
            return;
        }
        let rows = &prepared.diff.rows;
        let numbered = |line: &git::DiffLine| (if staged { line.old } else { line.new }).is_some();
        if visual.anchor.number.is_some() && !rows.iter().any(numbered) {
            // The file was deleted or emptied: the text is gone.
            self.visual = None;
            return;
        }
        visual.anchor.follow(prepared, staged);
        let anchor = Some(visual.anchor.line).filter(|_| !visual.on_fold.0);
        let head = self
            .cursors
            .get(&file)
            .filter(|_| !visual.on_fold.1)
            .map(|cursor| {
                if cursor.diff.ptr_eq(&Arc::downgrade(prepared)) {
                    cursor.line
                } else {
                    cursor::find_again(&prepared.diff.rows, cursor, staged)
                }
            });
        if self.settings.full {
            return;
        }
        for line in anchor.into_iter().chain(head) {
            let shown = self.expanded_layout(file, prepared, false);
            let rows = shown.as_deref().unwrap_or(&prepared.layouts[0]);
            if !rows.iter().any(|row| row.left == Some(line)) {
                self.reveal_lines(file, prepared, line..line + 1);
            }
        }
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
        let events_tx = Events(events_tx);
        let (requests, requests_rx) = mpsc::channel();
        let repo_input = project_path_for_input(&repo);
        let latest_generation = Arc::new(AtomicU64::new(0));
        let worker_generation = latest_generation.clone();
        let on_screen = Arc::new(Watch::default());
        let worker_watch = on_screen.clone();
        let loads = loader::start(events_tx.clone(), latest_generation.clone());
        thread::spawn(move || {
            let mut next = None;
            while let Some(request) = next.take().or_else(|| requests_rx.recv().ok()) {
                match request {
                    Request::Refresh(request) => {
                        if worker_generation.load(Ordering::Relaxed) != request.generation {
                            continue;
                        }
                        next = watch(
                            request,
                            &worker_watch,
                            &worker_generation,
                            &requests_rx,
                            &events_tx,
                        );
                    }
                    Request::ToggleStaging(generation, repo, files) => {
                        let result = git::toggle_staging_files(&repo, &files);
                        if let Some(file) = files.into_iter().next() {
                            events_tx.send(Event::Staging(generation, file, result));
                        }
                    }
                    Request::StageHunk(generation, comparison, index, prepared, block) => {
                        let result =
                            git::stage_change_block(&comparison, index, &prepared.diff.rows, block);
                        let file = file_key(&comparison.files[index]);
                        events_tx.send(Event::HunkStaging(generation, file, result));
                    }
                    Request::Reload {
                        generation,
                        repo,
                        mut target,
                        source,
                        limit,
                        select_tip,
                    } => {
                        if worker_generation.load(Ordering::Relaxed) != generation {
                            continue;
                        }
                        if select_tip {
                            // The history decides what to compare.
                            let history = read_history(&repo, source, limit);
                            let tip = history.as_ref().map(|history| {
                                history
                                    .commits
                                    .first()
                                    .map_or(git::Target::Worktree, |commit| {
                                        git::Target::Commit(commit.id.clone())
                                    })
                            });
                            let result = match tip {
                                Ok(tip) => {
                                    target = tip;
                                    git::compare(&repo, target.clone()).map(Arc::new)
                                }
                                Err(error) => Err(error.clone()),
                            };
                            events_tx.send(Event::History(generation, history));
                            events_tx.send(Event::Comparison(generation, target, result));
                            continue;
                        }
                        thread::scope(|scope| {
                            scope.spawn(|| {
                                let history = read_history(&repo, source, limit);
                                events_tx.send(Event::History(generation, history));
                            });
                            let result = git::compare(&repo, target.clone()).map(Arc::new);
                            events_tx.send(Event::Comparison(generation, target, result));
                        });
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
            loads,
            on_screen,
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
            snapshot: None,
            next_full_refresh: Instant::now(),
            urgent: None,
            prefetched: None,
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
            vim: vim::Vim::default(),
            motions: Vec::new(),
            sideways: None,
            unfold: false,
            copy_lines: 0,
            visual: None,
            visual_key: None,
            column: None,
            clicked: None,
            scroll_to_column: None,
            help_scroll: 0.0,
            cursors: HashMap::new(),
            staged_from: None,
            moved_on: false,
            code_scroll_x: 0.0,
            code_height: 0.0,
            hunk_key: None,
            advance_to: None,
            toasts: toast::Toasts::default(),
            expansions: HashMap::new(),
            wrap_cache: None,
            row_width_cache: None,
            revision_picker: None,
            code_anchor: None,
        }
    }

    /// Whether the light palette is active, resolving `Theme::System`.
    fn is_light(&self, ctx: &egui::Context) -> bool {
        let system = ctx.system_theme().map(|theme| theme == egui::Theme::Light);
        self.settings.theme.is_light(system)
    }

    /// Reload immediately, keeping the current view when one is loaded.
    fn reload_now(&mut self) {
        if self.comparison.is_some() {
            self.refs = None;
            self.snapshot = None;
            // Replace a refresh that is still watching for changes.
            self.generation += 1;
            self.latest_generation
                .store(self.generation, Ordering::Relaxed);
            self.urgent = None;
            self.refresh_pending = false;
            self.requested = self.cache.keys().copied().collect();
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
        self.urgent = None;
        self.refresh_pending = false;
        self.refresh_error = None;
        self.refs = None;
        self.next_refresh = Instant::now() + REFRESH_INTERVAL;
        self.loading = true;
        self.follow_file = None;
        self.advance_to = None;
        self.snapshot = None;
        // Another revision of the same project stays on screen until the new
        // comparison is there, instead of flashing an empty window.
        if self.comparison.is_none() {
            self.reset_view();
        }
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

    /// Forget everything that belongs to the comparison on screen.
    fn reset_view(&mut self) {
        self.comparison = None;
        self.tree = Tree::default();
        self.staged_tree = Tree::default();
        self.selected = None;
        self.cache.clear();
        self.requested.clear();
        self.scroll_offsets.clear();
        self.pending_scroll = None;
        self.cursors.clear();
        self.staged_from = None;
        self.expansions.clear();
    }

    fn staging_in_progress(&self) -> bool {
        self.loading || self.staging_pending || self.follow_file.is_some()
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
        let order = self.sidebar_order();
        let advance_to = self
            .selected
            .and_then(|selected| keys::advance_target(comparison, &order, selected, indices));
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
        self.urgent = None;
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
                self.moved_on = false;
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
    /// Returns whether it was sent to the worker.
    fn stage_hunk(
        &mut self,
        index: usize,
        prepared: &Arc<Prepared>,
        block: std::ops::Range<usize>,
    ) -> bool {
        let Some(comparison) = self.comparison.clone() else {
            return false;
        };
        let Some(file) = comparison
            .files
            .get(index)
            .filter(|_| comparison.working_tree)
        else {
            return false;
        };
        if let Some(reason) = self.hunk_unavailable(file) {
            self.toasts.info(reason);
            return false;
        }
        self.generation += 1;
        self.latest_generation
            .store(self.generation, Ordering::Relaxed);
        self.urgent = None;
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
            Ok(()) => {
                self.staging_pending = true;
                self.moved_on = false;
                self.advance_to = None;
                return true;
            }
            Err(_) => self.staging_error = Some("Repository worker is unavailable".into()),
        }
        false
    }

    /// Select a file for the user. While something is being staged this also
    /// calls off the move to the next file that would follow.
    fn user_select(&mut self, index: usize) {
        if self.selected != Some(index) {
            self.selected = Some(index);
            if self.staging_pending {
                self.moved_on = true;
                self.advance_to = None;
            }
        }
    }

    /// Open the working-tree file in the user's editor.
    fn open_file(&mut self, c: &Comparison, index: usize, line: usize) {
        let file = &c.files[index];
        let name = file.path.to_string_lossy().into_owned();
        let path = c.repo.join(&file.path);
        if std::fs::symlink_metadata(&path).is_err() {
            self.toasts
                .error(format!("{name} does not exist in the working tree"));
            return;
        }
        let sender = self.toasts.sender();
        match actions::open_in_editor(&path, line, move |error| {
            let _ = sender.send((toast::Kind::Error, error));
            wake_ui();
        }) {
            Ok(()) => self.toasts.info(format!("Opening {name}")),
            Err(error) => self.toasts.error(error),
        }
    }

    /// Copy the file's changes as a unified diff.
    fn copy_patch(&mut self, ctx: &egui::Context, c: &Comparison, index: usize) {
        match git::file_patch(c, index) {
            Ok(text) if text.is_empty() => self.toasts.info("No changes to copy"),
            Ok(text) => {
                ctx.copy_text(text);
                self.toasts.info("Copied patch");
            }
            Err(error) => self.toasts.error(format!("Could not copy patch: {error}")),
        }
    }

    /// Run `action` on the change block `block` (diff lines) of a file.
    fn hunk_action(
        &mut self,
        ctx: &egui::Context,
        c: &Comparison,
        index: usize,
        prepared: &Arc<Prepared>,
        action: HunkAction,
        block: std::ops::Range<usize>,
    ) -> bool {
        let lines = &prepared.diff.rows;
        match action {
            HunkAction::Stage => return self.stage_hunk(index, prepared, block),
            HunkAction::Copy => {
                // Blocks with touching context share a hunk, as in `git diff`.
                let hunks = patch::hunks(lines, 3);
                if let Some(hunk) = patch::hunk_at(&hunks, block.start) {
                    ctx.copy_text(patch::hunk_patch(&c.files[index], lines, hunk));
                    self.toasts.info("Copied hunk");
                }
            }
            HunkAction::Open => {
                let line = lines[block.clone()]
                    .iter()
                    .find_map(|line| line.new)
                    .or_else(|| lines[..block.start].iter().rev().find_map(|line| line.new))
                    .unwrap_or(1);
                self.open_file(c, index, line);
            }
        }
        false
    }

    /// Stop selecting text when its file or the diff pane was left.
    fn check_visual(&mut self) {
        let shown = self
            .comparison
            .as_ref()
            .zip(self.selected)
            .map(|(c, index)| file_id(c, index));
        if self.vim.pane != Pane::Diff || self.visual.as_ref().map(|visual| visual.file) != shown {
            self.visual = None;
        }
    }

    /// The row the cursor of a file is on now, if it has one. When the rows
    /// have changed since it was last shown, also the height in the view it
    /// had, to keep it there.
    fn cursor_row(
        &mut self,
        file: egui::Id,
        staged: bool,
        prepared: &Arc<Prepared>,
        view: &cursor::Rows,
        layout: cursor::Layout,
    ) -> Option<(usize, Option<f32>)> {
        let cursor = self.cursors.get_mut(&file)?;
        let lines = &prepared.diff.rows;
        let changed = !cursor.diff.ptr_eq(&Arc::downgrade(prepared));
        if changed {
            cursor.line = cursor::find_again(lines, cursor, staged);
        }
        let height = (changed || cursor.layout != layout).then_some(cursor.height);
        Some((view.row_of(cursor.line), height))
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
            self.next_full_refresh = now;
        }
        self.was_focused = focused;
        self.on_screen.focused.store(focused, Ordering::Relaxed);
        if focused && now >= self.next_refresh {
            self.start_refresh(now);
        }
    }

    fn start_refresh(&mut self, now: Instant) {
        if self.loading || self.staging_pending || self.refresh_pending {
            return;
        }
        self.next_refresh = now + REFRESH_INTERVAL;
        let Some(comparison) = self.comparison.clone() else {
            return;
        };
        let force = now >= self.next_full_refresh;
        if force {
            self.next_full_refresh = now + FULL_REFRESH_INTERVAL;
        }
        let request = RefreshRequest {
            generation: self.generation,
            comparison,
            advance_to: self.advance_to.clone(),
            snapshot: self.snapshot.clone(),
            force,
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
        self.next_refresh = Instant::now() + REFRESH_INTERVAL;
        let advance_to = self.advance_to.take();
        // The user moved on while this was read: take the new file list, but
        // stay on their file.
        let moved_to = Some(self.selected_key()).filter(|key| *key != selected);
        if moved_to.is_some() && result.is_err() {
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
        self.urgent = None;
        self.cache = self.unchanged_files(&c, &result.snapshot);
        self.requested = self.cache.keys().copied().collect();
        self.snapshot = Some(result.snapshot);
        if let Some(key) = moved_to {
            if let Some((index, prepared)) = result.selected {
                self.requested.insert(index);
                self.cache.entry(index).or_insert(Ok(prepared));
            }
            self.selected = key
                .and_then(|key| find_file(&c, &key))
                .or_else(|| keys::file_order(&c).first().copied());
            self.comparison = Some(c);
            return;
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
        if let Some(index) = advance_to.and_then(|key| find_exact(&c, &key)) {
            self.selected = Some(index);
            self.pending_scroll = None;
        }
        if self.selected.is_none() {
            self.selected = keys::file_order(&c).first().copied();
        }
        self.comparison = Some(c);
    }

    /// Loaded files whose diffs are the same in the comparison `new`, read
    /// from the repository state `now`, under their index there.
    fn unchanged_files(
        &self,
        new: &Comparison,
        now: &git::Snapshot,
    ) -> HashMap<usize, Result<Arc<Prepared>, String>> {
        let Some(old) = self.comparison.as_deref() else {
            return HashMap::new();
        };
        let before = self.snapshot.as_deref();
        let same_revisions = !new.working_tree && (&old.old, &old.new) == (&new.old, &new.new);
        self.cache
            .iter()
            .filter(|(_, result)| result.is_ok())
            .filter_map(|(&index, result)| {
                let file = old.files.get(index)?;
                let same = same_revisions
                    || new.working_tree
                        && before.is_some_and(|before| before.same_file(now, &file.path));
                let index = find_exact(new, &file_key(file)).filter(|_| same)?;
                (new.files[index] == *file).then(|| (index, result.clone()))
            })
            .collect()
    }

    fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.accept(event);
        }
        if let Ok(mut selected) = self.on_screen.selected.lock() {
            *selected = self.selected_key();
        }
        // Until staging has finished the old file list no longer matches the
        // index, and a file loaded now would show up empty.
        if self.staging_in_progress() {
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        if !self.cache.contains_key(&index) {
            self.load_file(index, false);
        } else if self.prefetched != Some((self.generation, index)) {
            self.prefetched = Some((self.generation, index));
            let order = self.sidebar_order();
            if let Some(position) = order.iter().position(|&i| i == index) {
                self.trim_cache(&order, position);
                let neighbours = [
                    order.get(position + 1),
                    position.checked_sub(1).and_then(|i| order.get(i)),
                    order.get(position + 2),
                ];
                for &neighbour in neighbours.into_iter().flatten() {
                    self.load_file(neighbour, true);
                }
            }
        }
    }

    /// Request a file unless it is loaded or on its way.
    fn load_file(&mut self, index: usize, prefetch: bool) {
        // A prefetch may still be waiting, so the selected file asks again.
        let first = self.requested.insert(index);
        if self.cache.contains_key(&index) || !first && (prefetch || self.urgent == Some(index)) {
            return;
        }
        if !prefetch {
            self.urgent = Some(index);
        }
        if let Some(comparison) = self.comparison.clone() {
            let _ = self.loads.send(loader::Load {
                generation: self.generation,
                index,
                comparison,
                options: self.load_options(),
                prefetch,
            });
        }
    }

    /// Forget the loaded files farthest from the selected one.
    fn trim_cache(&mut self, order: &[usize], selected: usize) {
        if self.cache.len() <= MAX_CACHED_FILES {
            return;
        }
        let from = selected.saturating_sub(MAX_CACHED_FILES / 2);
        let to = (selected + MAX_CACHED_FILES / 2).min(order.len());
        let near: std::collections::HashSet<usize> = order[from..to].iter().copied().collect();
        self.cache.retain(|index, _| near.contains(index));
        self.requested.retain(|index| near.contains(index));
    }

    fn accept(&mut self, event: Event) {
        match event {
            Event::Refreshed(generation, selected, result) => {
                self.accept_refresh(generation, selected, result)
            }
            Event::Unchanged(generation) if generation == self.generation => {
                self.refresh_pending = false;
                self.refresh_error = None;
                self.next_refresh = Instant::now() + REFRESH_INTERVAL;
            }
            Event::Staging(generation, file, result) => {
                self.staging_pending = false;
                if generation == self.generation {
                    match result {
                        Ok(()) => {
                            self.follow_file = if self.moved_on {
                                self.selected_key()
                            } else {
                                Some((file.path, !file.staged))
                            };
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
                            self.follow_file = if self.moved_on {
                                self.selected_key()
                            } else {
                                Some(file)
                            };
                            self.start_refresh(Instant::now());
                        }
                        Err(error) => {
                            self.advance_to = None;
                            self.staged_from = None;
                            self.staging_error = Some(error);
                        }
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
                self.reset_view();
                self.next_refresh = Instant::now() + REFRESH_INTERVAL;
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
                if self.urgent == Some(index) {
                    self.urgent = None;
                }
            }
            Event::FileSkipped(generation, index) if generation == self.generation => {
                self.requested.remove(&index);
                if self.urgent == Some(index) {
                    self.urgent = None;
                }
            }
            _ => {}
        }
    }
}

/// Snapshots do not see changes to Git's configuration or attributes.
const FULL_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
/// Loaded files kept around the selected one.
const MAX_CACHED_FILES: usize = 32;

/// Longer lines are laid out only as far as they are in view.
const LONG_LINE_CHARS: usize = 4000;
const CODE_ROW_HEIGHT: f32 = 16.0;
const SPLIT_COLUMN_GAP: f32 = 12.0;
const SIDEBAR_DIVIDER_WIDTH: f32 = 10.0;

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

/// The raised sheet the diff is shown on.
/// `focused` marks it as the pane the keyboard acts on.
fn sheet_frame(ctx: &egui::Context, focused: bool, outer_margin: egui::Margin) -> egui::Frame {
    let style = ctx.style();
    let stroke = if focused {
        let accent = theme::palette(style.visuals.dark_mode).accent;
        egui::Stroke::new(
            style.visuals.window_stroke.width,
            accent.gamma_multiply(0.75),
        )
    } else {
        style.visuals.window_stroke
    };
    let frame = egui::Frame::new()
        .fill(style.visuals.extreme_bg_color)
        .stroke(stroke)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .outer_margin(outer_margin);
    if theme::garden() {
        let mut margin = egui::Margin::symmetric(14, 10);
        margin.top += garden::OVERHANG as i8;
        frame
            .corner_radius(egui::CornerRadius {
                sw: 14,
                se: 14,
                ..Default::default()
            })
            .inner_margin(margin)
    } else {
        frame
    }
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
    // Load the syntax definitions while the window opens.
    thread::spawn(highlight::warm_up);
    if garden::chosen(&viewer) {
        let light = viewer.settings.theme.is_light(None);
        thread::spawn(move || garden::warm_up(light));
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("differ")
            .with_inner_size([1280.0, 800.0])
            .with_icon(egui::IconData::default()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Differ",
        options,
        Box::new(move |creation| {
            install_fonts(&creation.egui_ctx);
            let _ = UI.set(creation.egui_ctx.clone());
            Ok(Box::new(App { viewer, store }))
        }),
    );
    if let Err(error) = result {
        eprintln!("Could not open the window: {error}");
        std::process::exit(1);
    }
}

struct App {
    viewer: Viewer,
    store: SettingsStore,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        draw_ui(ctx, &mut self.viewer);
        self.store.save_changes(&self.viewer.settings);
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
    let title = egui::RichText::new(name.as_ref())
        .font(theme::display(ui.ctx(), 15.0))
        .strong();
    let button = ui
        .add(egui::Button::new(title).truncate())
        .on_hover_text(format!("Project: {}", repo.display()));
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
    viewer.reset_view();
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
            .corner_radius(6)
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
                            theme::primary_button(ui, "Compare with a branch or commit…")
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
                        egui::RichText::new("Recent projects")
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
    ui.label(egui::RichText::new("Recent").small().strong().weak());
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

/// The diff view toggles, laid out inside a wrapping row.
fn view_toggles(ui: &mut egui::Ui, viewer: &mut Viewer) {
    let settings = &mut viewer.settings;
    theme::segmented(
        ui,
        "split",
        &mut settings.split,
        &[(false, "Inline"), (true, "Side by side")],
    );
    theme::segmented(
        ui,
        "full",
        &mut settings.full,
        &[(false, "Changes"), (true, "Full file")],
    );
}

fn header_chip(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
    egui::Frame::new()
        .fill(ui.visuals().widgets.hovered.bg_fill)
        .corner_radius(theme::radius())
        .inner_margin(egui::Margin::symmetric(8, 2))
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
    let row = egui::vec2(ui.available_width(), 32.0);
    // A narrow pane keeps only the staging button beside the name.
    let roomy = row.x >= 360.0;
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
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
                let button =
                    ui.add_enabled(unavailable.is_none(), theme::primary_button(ui, label));
                if button
                    .on_hover_text("Space")
                    .on_disabled_hover_text(unavailable.unwrap_or_default())
                    .clicked()
                {
                    viewer.toggle_staging(&[index]);
                }
            }
            if roomy {
                file_buttons(ui, viewer, c, index, prepared);
            }
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // File name first, folder after it, so narrow panes truncate
                // the folder rather than the name.
                let mut job = egui::text::LayoutJob::default();
                let style = ui.style();
                egui::RichText::new(name.as_ref())
                    .font(theme::display(ui.ctx(), 15.0))
                    .strong()
                    .append_to(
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
        },
    );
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
        if !roomy {
            file_buttons(ui, viewer, c, index, prepared);
        }
    });
}

/// Open and copy the selected file.
fn file_buttons(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    c: &Comparison,
    index: usize,
    prepared: Option<&Arc<Prepared>>,
) {
    let file = &c.files[index];
    let prepared = prepared.filter(|prepared| !prepared.diff.rows.is_empty());
    ui.scope(|ui| {
        theme::pill_buttons(ui);
        let exists = std::fs::symlink_metadata(c.repo.join(&file.path)).is_ok();
        let open = ui
            .add_enabled(exists, egui::Button::new("Open"))
            .on_hover_text(format!(
                "Open at the first change with ${} or the default app",
                actions::EDITOR_VARIABLE
            ))
            .on_disabled_hover_text("This file does not exist in the working tree");
        if open.clicked() {
            let line = prepared
                .and_then(|prepared| patch::first_changed_line(&prepared.diff.rows))
                .unwrap_or(1);
            viewer.open_file(c, index, line);
        }
        ui.menu_button("Copy", |ui| {
            if ui
                .add(egui::Button::new("Path").shortcut_text("Ctrl+Shift+C"))
                .clicked()
            {
                ui.ctx().copy_text(file.path.to_string_lossy().into_owned());
                viewer.toasts.info("Copied path");
                ui.close();
            }
            if ui
                .button("Changes as patch")
                .on_hover_text("This file's unified diff, for git apply")
                .clicked()
            {
                viewer.copy_patch(ui.ctx(), c, index);
                ui.close();
            }
            ui.separator();
            for (label, right, done) in [
                ("Old version", false, "Copied old version"),
                ("New version", true, "Copied new version"),
            ] {
                let button = ui
                    .add_enabled(prepared.is_some(), egui::Button::new(label))
                    .on_hover_text("The whole file's text");
                if let Some(prepared) = prepared.filter(|_| button.clicked()) {
                    ui.ctx()
                        .copy_text(view::file_text(&prepared.diff.rows, right));
                    viewer.toasts.info(done);
                    ui.close();
                }
            }
        });
    });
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
        ui.label("Look");
        ui.radio_value(&mut viewer.settings.look, settings::Look::Garden, "Garden")
            .on_hover_text("Every changed file is a plant that blooms once it is staged");
        if viewer.settings.look == settings::Look::Garden {
            ui.indent("garden", |ui| {
                ui.checkbox(&mut viewer.settings.low_garden, "Keep it low")
                    .on_hover_text("Leave more room for the code");
            });
        }
        ui.radio_value(&mut viewer.settings.look, settings::Look::Plain, "Plain")
            .on_hover_text("Neutral greys and nothing else");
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
        ui.separator();
        if ui
            .add(egui::Button::new("Keyboard shortcuts").shortcut_text("?"))
            .clicked()
        {
            viewer.show_shortcuts = true;
            ui.close();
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
    theme::pill_buttons(ui);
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
                // The sidebar shows it once a comparison is loaded.
                if viewer.comparison.is_none() {
                    project_menu(ui, viewer);
                }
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
                        branch_label.to_owned(),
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
                        format!("Branch: {branch_label}")
                    } else {
                        format!("Branch: {}", history.source)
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
                            let backing = ui.painter().add(egui::Shape::Noop);
                            let garden = theme::garden();
                            if garden {
                                ui.add_space(15.0);
                            }
                            let label = ui
                                .add(egui::Label::new(egui::RichText::new(shown).weak()).truncate())
                                .on_hover_text(&line);
                            if garden {
                                // Something to read it on in front of the sky.
                                ui.painter().set(
                                    backing,
                                    egui::Shape::rect_filled(
                                        label.rect.expand2(egui::vec2(11.0, 3.0)),
                                        theme::radius(),
                                        ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.85),
                                    ),
                                );
                            }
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
                ui.visuals().window_stroke.color.gamma_multiply(0.6)
            };
            let grip = egui::Rect::from_center_size(rect.center(), egui::vec2(3.0, 32.0));
            ui.painter().rect_filled(grip, 2.0, color);
            response.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal)
        })
        .inner
}

/// Lay out the whole window for one frame: toolbar, sidebar, diff pane,
/// toasts and the shortcuts window. Needs only an egui context, so tests can
/// render it headlessly; fonts and settings persistence are up to the caller.
fn draw_ui(ctx: &egui::Context, viewer: &mut Viewer) {
    viewer.poll();
    viewer.check_visual();
    let focused = ctx.input(|input| input.raw.focused);
    viewer.schedule_refresh(focused, Instant::now());
    // Everything else that needs a frame asks for one: input, animations, and
    // worker threads when they have a result.
    if focused && !viewer.refresh_pending {
        ctx.request_repaint_after(
            viewer
                .next_refresh
                .saturating_duration_since(Instant::now()),
        );
    }
    let copy_path_shortcut = ctx.input_mut(|input| {
        // The window layer reports Ctrl+Shift+C as a copy command, like Ctrl+C.
        let held = input.modifiers.ctrl && input.modifiers.shift;
        let events = input.events.len();
        input
            .events
            .retain(|event| !(held && matches!(event, egui::Event::Copy)));
        input.events.len() < events || held && input.key_pressed(egui::Key::C)
    });
    if copy_path_shortcut {
        if let (Some(comparison), Some(index)) = (&viewer.comparison, viewer.selected) {
            if let Some(file) = comparison.files.get(index) {
                ctx.copy_text(file.path.to_string_lossy().into_owned());
                viewer.toasts.info("Copied path");
            }
        }
    }
    vim::handle_shortcuts(ctx, viewer);
    let light = viewer.is_light(ctx);
    theme::apply(ctx, light, viewer.settings.look);
    let garden = theme::garden();
    ctx.style_mut(|style| style.spacing.scroll = scrollbar_style(false));
    if garden {
        garden::soil(ctx, light);
    } else {
        theme::paint_backdrop(ctx, light);
    }
    let error_color = status_color('D', !light);
    handle_dropped_folder(ctx, viewer);
    let planted = garden.then(|| garden::show(ctx, viewer, light));
    if let Some(c) = viewer.comparison.clone() {
        let max_sidebar_width = (ctx.content_rect().width() - 220.0 - SIDEBAR_DIVIDER_WIDTH)
            .clamp(settings::SIDEBAR_MIN, settings::SIDEBAR_MAX);
        let sidebar_width = viewer
            .sidebar_resize
            .unwrap_or(viewer.settings.sidebar_width)
            .clamp(settings::SIDEBAR_MIN, max_sidebar_width);
        let frame = egui::Frame::new().inner_margin(egui::Margin {
            // Room for the root, and for the turf that hangs into the panel.
            left: if garden { garden::ROOT_SPACE as i8 } else { 14 },
            right: 2,
            top: if garden { 18 } else { 10 },
            bottom: if garden { 0 } else { 8 },
        });
        egui::SidePanel::left("files")
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .exact_width(sidebar_width)
            .resizable(false)
            .show(ctx, |ui| {
                theme::in_soil(ui, |ui| {
                    if garden {
                        garden::main_root(ui, ui.max_rect());
                    }
                    frame.show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        sidebar::panel(ui, viewer, &c, light);
                    });
                });
                if ui.input(|i| i.pointer.any_pressed()) && ui.ui_contains_pointer() {
                    viewer.vim.pane = Pane::Files;
                    ctx.request_repaint();
                }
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
    let left = if viewer.comparison.is_some() { 0 } else { 12 };
    if !garden {
        egui::TopBottomPanel::top("toolbar")
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                left: left + 4,
                right: 14,
                top: 8,
                bottom: 6,
            }))
            .show(ctx, |ui| toolbar(ui, viewer));
    }
    if viewer.selected.is_none() {
        viewer.vim.pane = Pane::Files;
    }
    let diff_focused = viewer.vim.pane == Pane::Diff;
    viewer.check_visual();
    let frame = sheet_frame(
        ctx,
        diff_focused,
        egui::Margin {
            left,
            right: if garden { 14 } else { 0 },
            top: 0,
            bottom: if garden { 12 } else { 0 },
        },
    );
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
        ui.add_space(8.0);
        let Some(result) = result else {
            ui.spinner();
            ui.label("Loading diff…");
            return;
        };
        let prepared = match result {
            Ok(p) => p,
            Err(error) => {
                viewer.visual = None;
                ui.colored_label(error_color, error);
                return;
            }
        };
        if let Some(summary) = &prepared.diff.summary {
            ui.label(summary);
        }
        if prepared.diff.rows.is_empty() {
            viewer.visual = None;
            return;
        }
        viewer.carry_revealed(file_id(&c, index), &prepared);
        viewer.follow_selection(file_id(&c, index), file.staged, &prepared);
        drop(prepared.decorate_in_background(&file.path));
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
        let line_height = row_height;
        let sideways = viewer.sideways.take().filter(|_| !wrap).map(|sideways| {
            let current = viewer.code_scroll_x;
            match sideways {
                Sideways::Columns(columns) => current + columns as f32 * glyph,
                Sideways::Start => 0.0,
                Sideways::End => {
                    // Show the end of the cursor's line.
                    let line = viewer.cursors.get(&file_id(&c, index));
                    let chars = line
                        .and_then(|cursor| prepared.line_widths.get(cursor.line))
                        .copied()
                        .unwrap_or(widest);
                    let cell = if split { column_width } else { viewport_width };
                    let end = gutter_width(cell, !split, glyph, digits);
                    end + (chars as f32 + 2.0) * glyph - cell
                }
            }
            .max(0.0)
        });
        let sideways = viewer
            .scroll_to_column
            .take()
            .filter(|_| !wrap)
            .or(sideways);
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
                sideways,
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
        // The height the code is seen through is measured when it is drawn;
        // the one of the last frame is right unless the window changed.
        let available = ui.available_height();
        let view = cursor::Rows {
            rows,
            diff: &prepared.diff,
            wrapped: wrap_offsets.as_deref().map(Vec::as_slice),
            line_height,
            spacing: row_spacing,
            viewport: if (available - viewer.code_height).abs() <= 24.0 {
                viewer.code_height
            } else {
                available
            },
        };
        let layout = cursor::Layout {
            split,
            full,
            rows: rows.len(),
            chars_per_line,
            zoom,
        };
        let mut offset = restore_offset
            .or_else(|| viewer.scroll_offsets.get(&scroll_key).copied())
            .unwrap_or(0.0);
        let mut moved = false;
        let mut row = viewer.cursor_row(scroll_key.0, file.staged, &prepared, &view, layout);
        if let Some((new_row, Some(height))) = row {
            // The rows changed around the cursor: it stays where it was.
            offset = view.clamp_offset(view.top(new_row) - height);
            moved = true;
        }
        let mut row = row.take().map(|(row, _)| row);
        if diff_focused && row.is_none() {
            row = Some(view.start(offset));
        }
        if let Some((from, old)) = &viewer.staged_from
            && !viewer.staging_pending
            && !old.ptr_eq(&Arc::downgrade(&prepared))
        {
            // On to the change after the one just staged, else the last one left.
            let next = row.filter(|_| *from == scroll_key.0).and_then(|row| {
                let starts = keys::change_block_starts(rows, &prepared.diff);
                let after = starts.iter().find(|&&start| start >= row);
                after.or(starts.last()).copied()
            });
            if let Some(next) = next {
                row = Some(next);
                offset = view.reveal(next, offset);
                moved = true;
            }
            viewer.staged_from = None;
        }
        let cell_gutter = gutter_width(width, !split, glyph, digits);
        let anchor_at =
            |line: usize| cursor::Cursor::new(&prepared, line, file.staged, layout, 0.0);
        // The cursor moved within its line, which may be taller than the view.
        let mut in_line = false;
        for motion in std::mem::take(&mut viewer.motions) {
            if let cursor::Motion::Text(step) = motion {
                if let (Some(visual), Some(row)) = (&mut viewer.visual, &mut row) {
                    let text = visual::Text {
                        view: &view,
                        side: split.then_some(visual.right),
                    };
                    (*row, visual.column) = text.step((*row, visual.column), step);
                    offset = view.reveal(*row, offset);
                    in_line = true;
                }
            } else {
                view.apply(motion, &mut row, &mut offset);
            }
            moved = true;
        }
        if let Some(key) = viewer.visual_key.take()
            && let Some(row) = &mut row
        {
            match (key, &mut viewer.visual) {
                (visual::Key::Toggle(kind), None) => {
                    let shown = rows[*row];
                    let known = viewer.column.as_ref().filter(|mark| {
                        let line = Some(mark.line.line);
                        mark.file == scroll_key.0 && (shown.left == line || shown.right == line)
                    });
                    // The new code, unless the line was only removed or the
                    // old one was clicked.
                    let right = match (shown.left, shown.right) {
                        (Some(line), _) if !split => {
                            prepared.diff.rows[line].kind != LineKind::Removed
                        }
                        (Some(_), None) => false,
                        (None, Some(_)) => true,
                        _ => known.is_none_or(|mark| mark.right),
                    };
                    let text = visual::Text {
                        view: &view,
                        side: split.then_some(right),
                    };
                    let column = known
                        .filter(|mark| !split || mark.right == right)
                        .map_or_else(|| text.first_column(*row), |mark| mark.column);
                    viewer.visual = Some(visual::Visual {
                        file: scroll_key.0,
                        kind,
                        right,
                        anchor: anchor_at(text.line(*row).unwrap_or(view.line_of(*row))),
                        anchor_column: column,
                        column,
                        on_fold: (false, false),
                    });
                    // The line may have been clicked at the edge of the view.
                    offset = view.reveal(*row, offset);
                    in_line = true;
                    // One selection at a time.
                    let ctx = ui.ctx();
                    ctx.plugin::<egui::text_selection::LabelSelectionState>()
                        .lock()
                        .clear_selection();
                    moved = true;
                }
                (visual::Key::Toggle(kind), Some(visual)) if visual.kind != kind => {
                    visual.kind = kind;
                }
                (visual::Key::Swap, Some(visual)) => {
                    let text = visual::Text {
                        view: &view,
                        side: split.then_some(visual.right),
                    };
                    let old = (*row, text.column(*row, visual.column));
                    *row = view.row_of(visual.anchor.line);
                    visual.column = visual.anchor_column;
                    visual.anchor = anchor_at(text.line(old.0).unwrap_or(view.line_of(old.0)));
                    visual.anchor_column = old.1;
                    offset = view.reveal(*row, offset);
                    in_line = true;
                    moved = true;
                }
                (_, Some(visual)) => {
                    let text = visual::Text {
                        view: &view,
                        side: split.then_some(visual.right),
                    };
                    let mut column = text.column(*row, visual.column);
                    if key == visual::Key::Copy {
                        let anchor = (view.row_of(visual.anchor.line), visual.anchor_column);
                        let selection = text.select(visual.kind, anchor, (*row, visual.column));
                        let (copied, lines) = selection.text(&prepared.diff.rows);
                        viewer.toasts.info(match (visual.kind, lines) {
                            (visual::Kind::Chars, 1) => "Copied selection".to_owned(),
                            (visual::Kind::Lines, 1) => "Copied line".to_owned(),
                            (_, 0) => "Nothing to copy here".to_owned(),
                            (_, lines) => format!("Copied {lines} lines"),
                        });
                        if lines > 0 {
                            ui.ctx().copy_text(copied);
                        }
                        // As in Vim, the cursor goes to where the text starts.
                        if (anchor.0, anchor.1) < (*row, column) {
                            (*row, column) = anchor;
                            offset = view.reveal(*row, offset);
                            moved = true;
                        }
                    }
                    let line = text.line(*row).unwrap_or(view.line_of(*row));
                    viewer.column = Some(visual::Mark {
                        file: scroll_key.0,
                        line: anchor_at(line),
                        column,
                        right: visual.right,
                    });
                    viewer.visual = None;
                }
                (_, None) => {}
            }
            ui.ctx().request_repaint();
        }
        let selection = viewer.visual.as_mut().zip(row).map(|(visual, row)| {
            let text = visual::Text {
                view: &view,
                side: split.then_some(visual.right),
            };
            let anchor = (view.row_of(visual.anchor.line), visual.anchor_column);
            visual.on_fold = (rows[anchor.0].gap.is_some(), rows[row].gap.is_some());
            text.select(visual.kind, anchor, (row, visual.column))
        });
        if let (Some(row), Some((line, column))) = (row, selection.and_then(|s| s.head))
            && wrap
            && in_line
        {
            // Bring the cursor's part of a line taller than the view into it.
            let text = &prepared.diff.rows[line].text;
            let before = view::display_width(&text[..visual::byte_at(text, column)]);
            let top = view.top(row) + (before / chars_per_line.max(1)) as f32 * row_height;
            let lowest = top + row_height - view.viewport;
            offset = view.clamp_offset(offset.clamp(lowest.min(top), top));
        }
        if let Some(visual::Selection {
            kind: visual::Kind::Chars,
            head: Some((line, column)),
            ..
        }) = selection.filter(|_| moved && !wrap)
        {
            // Keep the cursor in view sideways, with some columns around it.
            let text = &prepared.diff.rows[line].text;
            let left = view::display_width(&text[..visual::byte_at(text, column)]) as f32 * glyph;
            let (left, seen) = if split {
                (left, width - cell_gutter)
            } else {
                (left + cell_gutter, viewport_width)
            };
            let around = (5.0 * glyph).min(seen / 4.0);
            let now = if split {
                horizontal_offset
            } else {
                sideways.unwrap_or(viewer.code_scroll_x)
            };
            let target = if left + glyph + around > now + seen {
                left + glyph + around - seen
            } else if left - around - if split { 0.0 } else { cell_gutter } < now {
                left - around - if split { 0.0 } else { cell_gutter }
            } else {
                now
            }
            .max(0.0);
            if (target - now).abs() > 0.5 {
                viewer.scroll_to_column = Some(target);
                ui.ctx().request_repaint();
            }
        }
        if moved {
            restore_offset = Some(offset);
            viewer.clicked = None;
        }
        let mut unfolded = None;
        if std::mem::take(&mut viewer.unfold)
            && let Some(row) = row.filter(|&row| rows[row].gap.is_some())
        {
            unfolded = Some(view.hidden(row));
        }
        let count = std::mem::take(&mut viewer.copy_lines);
        if let Some(row) = row.filter(|&row| count > 0 && rows[row].gap.is_none()) {
            // Up to the next fold at most.
            let lines: Vec<&str> = rows[row..]
                .iter()
                .take(count)
                .map_while(|row| row.right.or(row.left))
                .map(|line| prepared.diff.rows[line].text.as_str())
                .collect();
            viewer.toasts.info(match lines.len() {
                1 => "Copied line".to_owned(),
                count => format!("Copied {count} lines"),
            });
            ui.ctx().copy_text(lines.join("\n"));
        }
        if let Some(action) = viewer.hunk_key.take() {
            let (top, bottom) = view.visible(offset);
            // With a cursor, only ever the change it is on.
            let start = match row {
                Some(row) => keys::block_start_of(rows, &prepared.diff, row),
                None => keys::current_block(rows, &prepared.diff, top, bottom),
            };
            let block = start.and_then(|start| keys::block_lines(rows, &prepared.diff, start));
            match (block, row) {
                (_, Some(row)) if action == HunkAction::Open => {
                    let line = cursor::editor_line(&prepared.diff.rows, view.line_of(row));
                    viewer.open_file(&c, index, line);
                }
                (Some(block), _) => {
                    if viewer.hunk_action(ui.ctx(), &c, index, &prepared, action, block) {
                        viewer.staged_from = Some((scroll_key.0, Arc::downgrade(&prepared)));
                        // After the last change, on to the next file, as when
                        // staging the whole file.
                        if patch::change_blocks(&prepared.diff.rows).len() == 1 {
                            let order = viewer.sidebar_order();
                            viewer.advance_to = keys::advance_target(&c, &order, index, &[index]);
                            viewer.vim.last_staged =
                                Some(file_key(file)).filter(|_| viewer.advance_to.is_none());
                        }
                    }
                }
                (None, _) if action == HunkAction::Open => {
                    let line = patch::first_changed_line(&prepared.diff.rows).unwrap_or(1);
                    viewer.open_file(&c, index, line);
                }
                (None, Some(_)) => viewer
                    .toasts
                    .info("The cursor is not on a change (n and p go to one)"),
                (None, None) => viewer.toasts.info("No change block in view"),
            }
        }
        let hunk_buttons = HunkButtons {
            stageable: c.working_tree,
            staged: file.staged,
            whole_file: file.untracked
                || file.status.starts_with('A')
                || file.status.starts_with('D'),
            unavailable: viewer.hunk_unavailable(file),
            // While the diff is focused the cursor line shows which change is
            // meant, and buttons would cover the code being read.
            current: row
                .filter(|_| !diff_focused)
                .and_then(|row| keys::block_start_of(rows, &prepared.diff, row)),
            // The character under the cursor stands out by itself.
            cursor: row.map(|row| {
                let chars = selection.is_some_and(|s| s.kind == visual::Kind::Chars);
                (row, diff_focused && !chars)
            }),
            selection,
            clicked: std::cell::Cell::new(None),
        };
        let scroll = scroll
            .id_salt(scroll_key)
            .auto_shrink([false, false])
            .scroll_bar_visibility(if show_change_marks {
                egui::scroll_area::ScrollBarVisibility::AlwaysVisible
            } else {
                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
            });
        let mut scroll = restore_code_scroll(scroll, restore_offset);
        if let Some(offset) = sideways.filter(|_| !split) {
            let most = (content_width - viewport_width).max(0.0);
            scroll = scroll.horizontal_scroll_offset(offset.min(most));
        }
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
                    &hunk_buttons,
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
                    &hunk_buttons,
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
                if garden {
                    let y = marks_rect.top() + bottom * marks_rect.height() - 26.0;
                    let edge = egui::pos2(marks_rect.right(), y);
                    garden::snail(ui, ui.painter(), edge);
                }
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
        let shown = output.state.offset.y;
        viewer.scroll_offsets.insert(scroll_key, shown);
        viewer.code_scroll_x = if split {
            horizontal_offset
        } else {
            output.state.offset.x
        };
        viewer.code_height = output.inner_rect.height();
        let view = cursor::Rows {
            viewport: output.inner_rect.height(),
            ..view
        };
        // Clicking in the code moves the cursor there.
        let pressed = ui
            .input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()))
            .flatten()
            .filter(|&pointer| {
                output.inner_rect.contains(pointer)
                    && ui.ctx().layer_id_at(pointer) == Some(ui.layer_id())
            });
        if let Some(pointer) = pressed {
            viewer.vim.pane = Pane::Diff;
            viewer.visual = None;
            let y = pointer.y - output.inner_rect.top() + shown;
            let clicked = view.at(y);
            row = Some(clicked);
            // Remember the character for `v`.
            let mut x = pointer.x - output.inner_rect.left();
            let second = width + SPLIT_COLUMN_GAP;
            let right = !split || x >= second;
            if split {
                x = if right { x - second } else { x } + horizontal_offset;
            } else {
                x += output.state.offset.x;
            }
            let mut x = (x - cell_gutter).max(0.0);
            if wrap {
                let above = ((y - view.top(clicked)) / row_height).max(0.0) as usize;
                x = x.min((chars_per_line as f32 - 0.5) * glyph)
                    + (above * chars_per_line) as f32 * glyph;
            }
            let line = view.line_of(clicked);
            let pointed = rows[clicked].right.filter(|_| split && right);
            let text = &prepared.diff.rows[pointed.unwrap_or(line)].text;
            // Some characters, such as emoji, are not as wide as the others.
            let cells = wrap || text.len() > LONG_LINE_CHARS;
            let column = ui.fonts_mut(|fonts| {
                visual::char_at(text, x, |c| {
                    if cells || c.is_ascii() {
                        glyph
                    } else {
                        fonts.glyph_width(&font, c)
                    }
                })
            });
            viewer.clicked = Some((scroll_key.0, clicked));
            viewer.column = Some(visual::Mark {
                file: scroll_key.0,
                line: anchor_at(pointed.unwrap_or(line)),
                column,
                right,
            });
            ui.ctx().request_repaint();
        }
        if let Some(row) = row {
            // Scrolling with the mouse takes the cursor along.
            let scrolled = (shown - offset).abs() > 0.5 && pressed.is_none();
            let clicked = viewer.clicked == Some((scroll_key.0, row));
            let kept = if clicked && view.touches(row, shown) {
                row
            } else {
                view.keep_in_view(row, shown, scrolled)
            };
            if kept != row {
                ui.ctx().request_repaint();
            }
            // While selecting side by side, follow the line of that side.
            let line = viewer
                .visual
                .as_ref()
                .and_then(|visual| {
                    let text = visual::Text {
                        view: &view,
                        side: split.then_some(visual.right),
                    };
                    text.line(kept)
                })
                .unwrap_or(view.line_of(kept));
            viewer.cursors.insert(
                scroll_key.0,
                cursor::Cursor::new(&prepared, line, file.staged, layout, view.top(kept) - shown),
            );
        }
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
        if let Some(lines) = output.inner.or(unfolded) {
            viewer.reveal_lines(scroll_key.0, &prepared, lines);
            ui.ctx().request_repaint();
        }
        if let Some((action, start)) = hunk_buttons.clicked.get()
            && let Some(block) = keys::block_lines(rows, &prepared.diff, start)
        {
            viewer.hunk_action(ui.ctx(), &c, index, &prepared, action, block);
        }
    });
    if let Some(planted) = &planted {
        garden::front(ctx, viewer, planted, light);
    }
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
    viewer.motions.clear();
    viewer.sideways = None;
    viewer.unfold = false;
    viewer.copy_lines = 0;
    if viewer.visual_key.take().is_some() {
        // No code is shown to select in, e.g. while it loads.
        viewer.visual = None;
    }
    // Files without a visible diff (binary, still loading) can still be opened.
    if viewer.hunk_key.take() == Some(HunkAction::Open)
        && let (Some(c), Some(index)) = (viewer.comparison.clone(), viewer.selected)
    {
        viewer.open_file(&c, index, 1);
    }
    let files = egui::containers::panel::PanelState::load(ctx, egui::Id::new("files"));
    let left = files.map_or(0.0, |panel| panel.rect.right());
    viewer.vim.typing = vim::typing(ctx);
    vim::pending_keys(ctx, viewer, left + SIDEBAR_DIVIDER_WIDTH + 14.0);
    let scroll = std::mem::take(&mut viewer.help_scroll);
    vim::shortcuts_window(ctx, &mut viewer.show_shortcuts, scroll);
}

fn split_horizontal_scroll(
    ui: &mut egui::Ui,
    file: egui::Id,
    viewport_width: f32,
    max_offset: f32,
    target: Option<f32>,
) -> f32 {
    if max_offset == 0.0 {
        return 0.0;
    }

    let salt = (file, "code-horizontal");
    let mut scroll = egui::ScrollArea::horizontal()
        .id_salt(salt)
        .max_width(viewport_width)
        .auto_shrink([false, true]);
    if let Some(offset) = target {
        scroll = scroll.horizontal_scroll_offset(offset.min(max_offset));
    }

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
    hunks: &HunkButtons,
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
        let rect = egui::Rect::from_min_size(top_left, egui::vec2(row_width, row_height));
        drawn.push((row_index, rect));
        cursor_row(ui, hunks, row_index, rect);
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
            hunks.selection.as_ref(),
        )
        .or(reveal);
    }
    hunk_buttons(ui, hunks, rows, &prepared.diff, &drawn, row_height, zoom);
    reveal
}

/// Highlight the row if the cursor is on it: strongly while the keyboard acts
/// on the diff, faintly otherwise.
fn cursor_row(ui: &egui::Ui, hunks: &HunkButtons, row: usize, rect: egui::Rect) {
    let Some((_, focused)) = hunks.cursor.filter(|(cursor, _)| *cursor == row) else {
        return;
    };
    let accent = theme::palette(ui.visuals().dark_mode).accent;
    let rect = rect
        .expand2(egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0))
        .intersect(ui.clip_rect().expand2(egui::vec2(0.0, rect.height())));
    let strength = if focused { 0.16 } else { 0.06 };
    ui.painter()
        .rect_filled(rect, 0.0, accent.gamma_multiply(strength));
    if focused {
        ui.painter().rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0, accent.gamma_multiply(0.45)),
            egui::StrokeKind::Inside,
        );
    }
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
    hunks: &HunkButtons,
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
        cursor_row(ui, hunks, row_index, rect);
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
                    hunks.selection.as_ref(),
                )
            })
            .inner
            .or(reveal);
        row_index += 1;
    }
    hunk_buttons(ui, hunks, rows, &prepared.diff, &drawn, line_height, zoom);
    reveal
}

/// What can be done with one change block, from its buttons or a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HunkAction {
    Stage,
    Copy,
    Open,
}

/// Per-hunk controls drawn over the code rows.
struct HunkButtons {
    /// Offer staging: only in the working tree.
    stageable: bool,
    /// The viewed entry is the Staged section's: its blocks are unstaged.
    staged: bool,
    /// New, deleted or untracked file: its one block is the whole file.
    whole_file: bool,
    /// Why staging is disabled, if it is.
    unavailable: Option<&'static str>,
    /// Start row of the change block the cursor is in.
    current: Option<usize>,
    /// Row of the cursor, and whether the keyboard acts on the diff.
    cursor: Option<(usize, bool)>,
    /// Text selected with the keyboard.
    selection: Option<visual::Selection>,
    /// The button clicked this frame, with the start row of its block.
    clicked: std::cell::Cell<Option<(HunkAction, usize)>>,
}

/// Draw Open, Copy and Stage/Unstage buttons at the right end of the hovered
/// and of the keyboard-current change block, on its first row in view so they
/// stay reachable in long blocks. `drawn` are the rows rendered this frame
/// with their rectangles; `line_height` is the height of a row's first visual
/// line. Drawn after the rows so the buttons are on top, while the rest of
/// each row keeps its text selection.
fn hunk_buttons(
    ui: &mut egui::Ui,
    hunks: &HunkButtons,
    rows: &[view::DisplayRow],
    diff: &FileDiff,
    drawn: &[(usize, egui::Rect)],
    line_height: f32,
    zoom: f32,
) {
    // The buttons are taller than a row; while the pointer is on them their
    // block stays hovered even where they overlap a neighbouring row.
    let memory = ui.id().with("hovered_hunk");
    let held = ui
        .data(|data| data.get_temp::<(usize, egui::Rect)>(memory))
        .filter(|(_, rect)| ui.rect_contains_pointer(*rect))
        .map(|(start, _)| start);
    let half_gap = egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0);
    let hovered = held.or_else(|| {
        drawn
            .iter()
            .find(|(_, rect)| ui.rect_contains_pointer(rect.expand2(half_gap)))
            .and_then(|&(row, _)| keys::block_start_of(rows, diff, row))
    });
    ui.data_mut(|data| data.remove::<(usize, egui::Rect)>(memory));
    let mut starts: Vec<usize> = hovered.into_iter().chain(hunks.current).collect();
    starts.dedup();
    let mut buttons = vec![
        (
            HunkAction::Open,
            "Open",
            "Open in your editor at this change (o)",
        ),
        (HunkAction::Copy, "Copy", "Copy this change as a patch (c)"),
    ];
    if hunks.stageable {
        buttons.push((
            HunkAction::Stage,
            if hunks.staged {
                "Unstage hunk"
            } else {
                "Stage hunk"
            },
            match (hunks.staged, hunks.whole_file) {
                (false, false) => "Add this change block to the index (x)",
                (true, false) => "Remove this change block from the index (x)",
                (false, true) => "This block is the whole file: stages the file (x)",
                (true, true) => "This block is the whole file: unstages the file (x)",
            },
        ));
    }
    let font = egui::FontId::proportional(12.5 * zoom.clamp(0.8, 1.5));
    let widths: Vec<f32> = buttons
        .iter()
        .map(|(_, label, _)| {
            let text = (*label).to_owned();
            ui.painter()
                .layout_no_wrap(text, font.clone(), egui::Color32::WHITE)
                .size()
                .x
                + 16.0
        })
        .collect();
    let clip = ui.clip_rect();
    for start in starts {
        let in_block = |row: usize| keys::block_start_of(rows, diff, row) == Some(start);
        let Some(&(_, rect)) = drawn
            .iter()
            .find(|(row, rect)| rect.top() >= clip.top() - 1.0 && in_block(*row))
        else {
            continue;
        };
        let height = line_height.max(20.0);
        let right = rect.right().min(clip.right()) - 6.0;
        // Keep clear of the edges of the view.
        let top = (rect.top() + (line_height - height) / 2.0)
            .min(clip.bottom() - height)
            .max(clip.top());
        let bar = egui::Rect::from_min_max(
            egui::pos2(right - widths.iter().sum::<f32>(), top),
            egui::pos2(right, top + height),
        );
        if hovered == Some(start) {
            ui.data_mut(|data| data.insert_temp(memory, (start, bar)));
        }
        ui.painter().rect(
            bar,
            10.0,
            theme::palette(ui.visuals().dark_mode).raised,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Outside,
        );
        let mut x = bar.left();
        for ((action, label, hover), width) in buttons.iter().zip(&widths) {
            let rect =
                egui::Rect::from_min_size(egui::pos2(x, bar.top()), egui::vec2(*width, height));
            x += width;
            let disabled = hunks.unavailable.filter(|_| *action == HunkAction::Stage);
            let response = ui
                .push_id((start, label), |ui| {
                    ui.add_enabled_ui(disabled.is_none(), |ui| {
                        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                        ui.spacing_mut().interact_size.y = 0.0;
                        let text = egui::RichText::new(*label).font(font.clone());
                        ui.put(rect, egui::Button::new(text).corner_radius(theme::radius()))
                    })
                    .inner
                })
                .inner
                .on_hover_text(*hover)
                .on_disabled_hover_text(disabled.unwrap_or_default());
            if response.clicked() {
                hunks.clicked.set(Some((*action, start)));
            }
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
    let noun = if count == 1 { "line" } else { "lines" };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(row_width, row_height), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Click to show {count} hidden {noun}"));
    // Not from the visuals: the scroll area recolours those for its scrollbar.
    let raised = theme::palette(ui.visuals().dark_mode).raised;
    let fill = raised.gamma_multiply(if response.hovered() { 1.0 } else { 0.45 });
    ui.painter().rect_filled(rect, 0.0, fill);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let font = egui::FontId::new(13.0 * zoom, body.family);
    let mut text = format!("··· {count} unchanged {noun} ···");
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
                    egui::Button::new(egui::RichText::new(label).font(font.clone()))
                        .small()
                        .wrap_mode(egui::TextWrapMode::Extend),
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
    selection: Option<&visual::Selection>,
) -> Option<std::ops::Range<usize>> {
    let row = &rows[row_index];
    ui.push_id(row_index, |ui| {
        if let Some(count) = row.gap {
            let row_width = if split {
                width * 2.0 + SPLIT_COLUMN_GAP
            } else {
                width
            };
            let hidden = view::gap_lines(rows, row_index, prepared.diff.rows.len());
            if selection.is_some_and(|selection| selection.covers(hidden.start)) {
                let size = egui::vec2(row_width, row_height);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(ui.cursor().min, size),
                    0.0,
                    theme::palette(ui.visuals().dark_mode).selection,
                );
            }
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
                selection,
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
                selection,
            );
        } else {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::hover());
            cell(
                ui, prepared, row.left, false, true, rect, 0.0, zoom, wrap, selection,
            );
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
    // Collect the marks per pixel first: a large diff has far more changed
    // rows than the strip has pixels.
    const REMOVED: u8 = 1;
    const ADDED: u8 = 2;
    let mut pixels = vec![0u8; rect.height().ceil() as usize];
    let last = pixels.len() - 1;
    for (row_index, row) in rows.iter().enumerate() {
        let mut marks = 0;
        for line_index in [row.left, row.right].into_iter().flatten() {
            match diff.rows.get(line_index).map(|line| line.kind) {
                Some(LineKind::Removed) => marks |= REMOVED,
                Some(LineKind::Added) => marks |= ADDED,
                _ => {}
            }
        }
        if marks != 0 {
            let y = (row_index as f32 + 0.5) / rows.len() as f32 * rect.height();
            let y = (y as usize).min(last);
            for pixel in &mut pixels[y.saturating_sub(1)..=(y + 1).min(last)] {
                *pixel |= marks;
            }
        }
    }
    let painter = ui.painter().with_clip_rect(rect);
    let dark = ui.visuals().dark_mode;
    let half = rect.center().x;
    let mut top = 0;
    for run in pixels.chunk_by(|a, b| a == b) {
        let bottom = top + run.len();
        let y = rect.top() + top as f32..=rect.top() + bottom as f32;
        top = bottom;
        let both = run[0] == REMOVED | ADDED;
        for (mark, status, x) in [
            (REMOVED, 'D', rect.left()..=half),
            (ADDED, 'A', half..=rect.right()),
        ] {
            if run[0] & mark != 0 {
                let x = if both { x } else { rect.left()..=rect.right() };
                painter.rect_filled(
                    egui::Rect::from_x_y_ranges(x, y.clone()),
                    0.0,
                    status_color(status, dark),
                );
            }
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
    // The garden has a vine or leaves before the numbers.
    let pad = glyph * if theme::garden() { 3.4 } else { 1.0 };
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
    let strength = if dark_mode { 0.34 } else { 0.16 };
    match kind {
        LineKind::Added => theme::row_tint(true, dark_mode).gamma_multiply(strength),
        LineKind::Removed => theme::row_tint(false, dark_mode).gamma_multiply(strength),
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
    marked: &Marked,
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
        .chain(
            [&marked.selected, &marked.caret]
                .into_iter()
                .flat_map(|range| [range.start, range.end]),
        )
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
        let p = theme::palette(dark_mode);
        let caret = marked.caret.contains(&start);
        job.append(
            &text[start..end].replace('\t', "    "),
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: if caret { p.on_accent } else { color },
                background: if caret {
                    p.accent
                } else if marked.selected.contains(&start) {
                    p.selection
                } else if emphasized {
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

/// Selected bytes of one line and those of the character under the cursor.
#[derive(Default)]
struct Marked {
    selected: std::ops::Range<usize>,
    caret: std::ops::Range<usize>,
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
    selection: Option<&visual::Selection>,
) {
    let Some(index) = index else {
        return;
    };
    let row = &prepared.diff.rows[index];
    let dark_mode = ui.visuals().dark_mode;
    let p = theme::palette(dark_mode);
    let ink = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let (tint, foreground, prefix) = match row.kind {
        LineKind::Added => (Some(theme::row_tint(true, dark_mode)), p.added, "+"),
        LineKind::Removed => (Some(theme::row_tint(false, dark_mode)), p.removed, "−"),
        LineKind::Note => (None, weak, " "),
        LineKind::Context => (None, ink, " "),
    };
    if let Some(tint) = tint {
        // Cover the spacing between rows, so a block reads as one shape.
        let block = rect.expand2(egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0));
        ui.painter().rect_filled(
            block,
            0.0,
            tint.gamma_multiply(if dark_mode { 0.15 } else { 0.11 }),
        );
        if theme::garden() {
            let glyph =
                ui.fonts_mut(|fonts| fonts.glyph_width(&egui::FontId::monospace(13.0 * zoom), 'M'));
            let rows = &prepared.diff.rows;
            let same = |other: Option<&git::DiffLine>| other.is_some_and(|o| o.kind == row.kind);
            garden::margin(
                ui.painter(),
                block,
                block.left() + 1.6 * glyph,
                zoom,
                row.kind == LineKind::Added,
                !same(index.checked_sub(1).and_then(|i| rows.get(i))),
                !same(rows.get(index + 1)),
                index,
            );
        } else {
            ui.painter().rect_filled(
                block.with_max_x(block.left() + 3.0),
                0.0,
                tint.gamma_multiply(0.9),
            );
        }
    } else if row.kind == LineKind::Note {
        ui.painter().rect_filled(rect, 0.0, p.raised);
    }
    let font = egui::FontId::monospace(13.0 * zoom);
    let color = weak.gamma_multiply(0.8);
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
    let mut text_ui = text_ui;
    let mut text = row.text.as_str();
    let mut marked = Marked::default();
    // Side by side, unchanged lines are on both sides.
    let selection = selection.filter(|s| s.side.is_none_or(|side| side == right));
    if let Some(selection) = selection
        && let Some(selected) = selection.bytes(&prepared.diff.rows, index)
    {
        let caret = selection
            .head
            .filter(|(line, _)| *line == index && selection.kind == visual::Kind::Chars)
            .map(|(_, column)| visual::byte_at(text, column));
        if selection.kind == visual::Kind::Lines {
            let area = text_rect.expand2(egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0));
            let clip = area.intersect(ui.clip_rect());
            let painter = ui.painter().with_clip_rect(clip);
            painter.rect_filled(area, 0.0, p.selection);
        } else if text.is_empty() {
            // Show that an empty line is selected.
            let start = text_ui.max_rect().left_top();
            let size = egui::vec2(glyph, wrap.map_or(rect.height(), |wrap| wrap.line_height));
            let fill = if caret.is_some() {
                p.accent
            } else {
                p.selection
            };
            let area = egui::Rect::from_min_size(start, size);
            text_ui.painter().rect_filled(area, 0.0, fill);
        } else {
            marked.selected = selected;
        }
        if let Some(start) = caret {
            let length = text[start..].chars().next().map_or(0, char::len_utf8);
            marked.caret = start..start + length;
        }
    }
    let mut syntax = prepared.line_syntax(index);
    let mut emphasis = prepared.emphasis.get(&index).map_or(&[][..], Vec::as_slice);
    if wrap.is_none() && prepared.line_widths[index] > LONG_LINE_CHARS {
        // Minified files: lay out only the part in view. The window moves in
        // steps, so scrolling mostly reuses the previous layout.
        const STEP: usize = 256;
        let clip = text_ui.clip_rect();
        let hidden = (clip.left() - text_ui.max_rect().left()).max(0.0);
        let first = (hidden / glyph) as usize / STEP * STEP;
        let count = ((clip.width().max(0.0) / glyph) as usize / STEP + 2) * STEP;
        let (range, column) = view::columns(text, first, count);
        for marked in [&mut marked.selected, &mut marked.caret] {
            let inside = |byte: usize| byte.clamp(range.start, range.end) - range.start;
            *marked = inside(marked.start)..inside(marked.end);
        }
        text = &text[range];
        // Lines this long have neither syntax colours nor emphasis.
        (syntax, emphasis) = (&[], &[]);
        text_ui.add_space(column as f32 * glyph);
    }
    let job = code_job(
        text,
        syntax,
        emphasis,
        font,
        foreground,
        emphasis_background(row.kind, dark_mode),
        dark_mode,
        wrap,
        &marked,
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
                        offset = super::split_horizontal_scroll(ui, file, 350.0, 200.0, None);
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
    fn watching_ends_with_the_next_request_or_without_focus() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let snapshot = Arc::new(git::snapshot(repo, false).unwrap());
        let request = || RefreshRequest {
            generation: 3,
            comparison: Arc::new(Comparison {
                repo: repo.into(),
                old: "HEAD".into(),
                new: "HEAD".into(),
                label: "test".into(),
                working_tree: false,
                files: Vec::new(),
            }),
            advance_to: None,
            snapshot: Some(snapshot.clone()),
            force: false,
            target: git::Target::Commit("HEAD".into()),
            selected: None,
            follow: None,
            source: None,
            limit: 1,
            refs: Some(snapshot.refs.clone()),
            load: git::LoadOptions::default(),
        };
        let latest = AtomicU64::new(3);
        let state = Watch::default();
        state.focused.store(true, Ordering::Relaxed);
        let (events_tx, events_rx) = mpsc::channel();
        let events = Events(events_tx);

        // A click is handled at once instead of after the interval.
        let (requests_tx, requests_rx) = mpsc::channel();
        requests_tx.send(Request::Refresh(request())).unwrap();
        let next = watch(request(), &state, &latest, &requests_rx, &events);
        assert!(matches!(next, Some(Request::Refresh(_))));
        assert!(matches!(events_rx.try_recv(), Ok(Event::Unchanged(3))));

        state.focused.store(false, Ordering::Relaxed);
        assert!(watch(request(), &state, &latest, &requests_rx, &events).is_none());
        assert!(matches!(events_rx.try_recv(), Ok(Event::Unchanged(3))));

        // The window is gone.
        drop(requests_tx);
        assert!(watch(request(), &state, &latest, &requests_rx, &events).is_none());
        assert!(events_rx.try_recv().is_err());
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
        assert!(!viewer.staging_pending, "the shown files may be outdated");
        viewer.loading = false;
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

    fn refresh(request: &RefreshRequest) -> Result<RefreshResult, String> {
        refresh_if_changed(request).map(|result| result.expect("something changed"))
    }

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
                advance_to: None,
                snapshot: None,
                force: false,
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
        viewer.tree = Tree::new(&c, false);
        viewer.staged_tree = Tree::new(&c, true);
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
            &Marked::default(),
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
                            &Marked::default(),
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
        let old = std::ops::Range { start: 16, end: 17 };
        assert_eq!(prepared.emphasis.get(&61), Some(&vec![old.clone()]));
        assert_eq!(prepared.emphasis.get(&62), Some(&vec![old, 18..23]));
        assert!(prepared.line_syntax(62).len() > 2);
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
                selection: None,
                stageable: true,
                staged: split,
                whole_file: false,
                unavailable: wrap.then_some("disabled"),
                current: keys::change_block_starts(rows, &prepared.diff)
                    .first()
                    .copied(),
                cursor: Some((0, true)),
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
                                    ui, viewport, rows, &offsets, split, 140.0, &prepared, 1.0,
                                    geometry, &hunks,
                                )
                            });
                        } else {
                            scroll.show_rows(ui, 16.0, rows.len(), |ui, range| {
                                render_code_rows(
                                    ui, range, rows, split, 140.0, 16.0, &prepared, 0.0, 1.0,
                                    &hunks,
                                )
                            });
                        }
                    });
                },
            );
        }
    }
}
