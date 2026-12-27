//! Keyboard shortcuts: Vim-style panes, prefixes and counts, the other
//! shortcuts, and the overlay listing them all.

use crate::sidebar::{FolderKey, ListRow};
use crate::{
    FileKey, HunkAction, Viewer, adjust_code_zoom, current_scroll_key,
    cursor::{Motion, Place, Sideways},
    keys, set_code_zoom, sidebar, theme,
    visual::{self, Kind, Step},
};
use eframe::egui::{self, Key, Modifiers};
use std::time::Duration;

/// How long a prefix such as Ctrl+W or a count waits for the next key.
const PREFIX_SECONDS: f64 = 5.0;
/// Columns that `h` and `l` scroll sideways.
const SIDEWAYS_COLUMNS: i64 = 8;
const MAX_COUNT: u32 = 99_999;

/// The part of the window that `h` `j` `k` `l` and similar keys act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Files,
    Diff,
}

/// A key that waits for a second one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    Window,
    G,
    Z,
    Next,
    Previous,
    Yank,
}

/// Keyboard state that lasts from one key to the next.
#[derive(Default)]
pub struct Vim {
    pub pane: Pane,
    prefix: Option<Prefix>,
    count: Option<u32>,
    /// A text field had the keyboard at the end of the last frame.
    pub typing: bool,
    /// Keys that wait for the next frame, so that everything happens in the
    /// order it was typed.
    later: Vec<egui::Event>,
    /// The file staged last with a key, if it was the last one of its section
    /// and the view stayed on it.
    pub last_staged: Option<FileKey>,
    /// When the pending prefix or count is dropped, in egui's time.
    deadline: f64,
}

impl Vim {
    fn pending(&self) -> bool {
        self.prefix.is_some() || self.count.is_some()
    }

    fn cancel(&mut self) {
        self.prefix = None;
        self.count = None;
    }

    /// The keys typed so far of an unfinished command.
    fn typed(&self) -> String {
        let mut text = self.count.map_or_else(String::new, |n| n.to_string());
        text.push_str(match self.prefix {
            Some(Prefix::Window) => "Ctrl+W",
            Some(Prefix::G) => "g",
            Some(Prefix::Z) => "z",
            Some(Prefix::Next) => "]",
            Some(Prefix::Previous) => "[",
            Some(Prefix::Yank) => "y",
            None => "",
        });
        text
    }

    /// What can follow the pending prefix.
    fn hint(&self) -> &'static str {
        match self.prefix {
            Some(Prefix::Window) => "h diff · l files · w other",
            Some(Prefix::G) => "g first line or file",
            Some(Prefix::Z) => "z t b place · o unfold · R full file · M changes",
            Some(Prefix::Next) => "c next change",
            Some(Prefix::Previous) => "c previous change",
            Some(Prefix::Yank) => "y copy line",
            None => "",
        }
    }
}

/// What was typed: a symbol by its character, since keyboard layouts put
/// symbols on different keys, or anything else by its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Symbol(char),
    Key(Key),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Press {
    /// `None` for keys that mean nothing here, which still end a prefix.
    token: Option<Token>,
    ctrl: bool,
    alt: bool,
    shift: bool,
    repeat: bool,
}

/// Whether `text` is a Latin letter beyond a to z, such as ś or ß.
fn latin_extra(text: &str) -> bool {
    text.chars().all(|c| ('\u{80}'..='\u{24f}').contains(&c))
}

/// The key press starting at `events[0]` and the number of events it spans.
/// A key and the text it types arrive as two events and count as one press.
fn read_press(events: &[egui::Event]) -> Option<(Press, usize)> {
    let symbol = |text: &str| {
        let mut chars = text.chars();
        chars
            .next()
            .filter(|c| chars.next().is_none() && !c.is_alphanumeric() && *c != ' ')
            .or_else(|| {
                text.parse::<u8>()
                    .ok()
                    .and_then(|n| char::from_digit(n.into(), 10))
            })
    };
    match events.first()? {
        egui::Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } => {
            let text = match events.get(1) {
                Some(egui::Event::Text(text)) => Some(text.as_str()),
                _ => None,
            };
            let letter = key.name().len() == 1 && key.name().as_bytes()[0].is_ascii_alphabetic();
            let token = match text {
                Some(text) if symbol(text).is_some() => symbol(text).map(Token::Symbol),
                // A letter such as ü on a key that is [ elsewhere, or ś typed
                // with AltGr. Other alphabets go by key.
                Some(text) if text != " " && (!letter || latin_extra(text)) => None,
                _ => Some(untyped(*key, modifiers.shift)),
            };
            let press = Press {
                token,
                // AltGr can be reported as Ctrl+Alt; the text shows it is not Ctrl.
                ctrl: modifiers.ctrl && !(modifiers.alt && matches!(token, Some(Token::Symbol(_)))),
                alt: modifiers.alt && !matches!(token, Some(Token::Symbol(_))),
                shift: modifiers.shift,
                repeat: *repeat,
            };
            let command = modifiers.command && !modifiers.ctrl;
            let token = press.token.filter(|_| !command);
            Some((Press { token, ..press }, if text.is_some() { 2 } else { 1 }))
        }
        // Text without a key, e.g. after a dead key.
        egui::Event::Text(text) => Some((
            Press {
                token: symbol(text).map(Token::Symbol),
                ctrl: false,
                alt: false,
                shift: false,
                repeat: false,
            },
            1,
        )),
        _ => None,
    }
}

/// The token of a key that came without text, as with Ctrl held.
fn untyped(key: Key, shift: bool) -> Token {
    Token::Symbol(match (key, shift) {
        (Key::Slash, false) => '/',
        (Key::Slash, true) | (Key::Questionmark, _) => '?',
        (Key::OpenBracket, false) => '[',
        (Key::CloseBracket, false) => ']',
        (Key::OpenBracket, true) | (Key::OpenCurlyBracket, _) => '{',
        (Key::CloseBracket, true) | (Key::CloseCurlyBracket, _) => '}',
        (Key::Num0, false) => '0',
        (Key::Num1, false) => '1',
        (Key::Num2, false) => '2',
        (Key::Num3, false) => '3',
        (Key::Num4, false) => '4',
        (Key::Num5, false) => '5',
        (Key::Num6, false) => '6',
        (Key::Num7, false) => '7',
        (Key::Num8, false) => '8',
        (Key::Num9, false) => '9',
        _ => return Token::Key(key),
    })
}

fn select(ctx: &egui::Context, viewer: &mut Viewer, index: Option<usize>) {
    if let Some(index) = index {
        if viewer.selected != Some(index) {
            // These were meant for the file shown before.
            viewer.motions.clear();
        }
        viewer.user_select(index);
        keys::reveal_this_frame(ctx);
    }
}

fn zoom_keys(ctx: &egui::Context, viewer: &mut Viewer) {
    // Consume the zoom keys so egui does not also zoom the whole interface.
    let zoom = ctx.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND, Key::Num0) {
            Some(None)
        } else if i.consume_key(Modifiers::COMMAND, Key::Plus)
            || i.consume_key(Modifiers::COMMAND, Key::Equals)
        {
            Some(Some(true))
        } else if i.consume_key(Modifiers::COMMAND, Key::Minus) {
            Some(Some(false))
        } else {
            None
        }
    });
    let scroll_key = current_scroll_key(viewer);
    match zoom {
        Some(Some(zoom_in)) => adjust_code_zoom(viewer, zoom_in, scroll_key),
        Some(None) => set_code_zoom(viewer, 1.0, scroll_key),
        None => {}
    }
}

/// Whether a text field has the keyboard.
pub fn typing(ctx: &egui::Context) -> bool {
    let focused = ctx.memory(|m| m.focused());
    focused.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
}

/// Handle the app's keyboard shortcuts. Call before drawing panels.
pub fn handle_shortcuts(ctx: &egui::Context, viewer: &mut Viewer) {
    zoom_keys(ctx, viewer);
    let now = ctx.input(|i| i.time);
    if now >= viewer.vim.deadline || !ctx.input(|i| i.raw.focused) {
        viewer.vim.cancel();
    }
    // Text fields and open menus get the keys instead.
    let later = std::mem::take(&mut viewer.vim.later);
    if !later.is_empty() {
        ctx.input_mut(|i| {
            i.events.splice(0..0, later);
        });
    }
    if typing(ctx) || egui::Popup::is_any_open(ctx) {
        viewer.vim.cancel();
        return;
    }
    let mut events = ctx.input_mut(|i| std::mem::take(&mut i.events));
    let is_escape = |event: &egui::Event| {
        matches!(
            event,
            egui::Event::Key {
                key: Key::Escape,
                pressed: true,
                ..
            }
        )
    };
    if std::mem::take(&mut viewer.vim.typing)
        && let Some(escape) = events.iter().position(is_escape)
    {
        // Escape left a text field before this frame began. It and what was
        // typed before it still belong to the field.
        viewer.vim.later = events.split_off(escape + 1);
        ctx.input_mut(|i| i.events = events);
        ctx.request_repaint();
        return;
    }
    let focused = ctx.memory(|m| m.focused());
    let mut kept = Vec::with_capacity(events.len());
    while !events.is_empty() {
        let Some((press, length)) = read_press(&events) else {
            let event = events.remove(0);
            let copy = matches!(event, egui::Event::Copy);
            if copy && viewer.visual.is_some() && !viewer.show_shortcuts {
                // The system's copy shortcut copies the selection, too.
                viewer.vim.cancel();
                viewer.visual_key = Some(visual::Key::Copy);
                viewer.vim.later = std::mem::take(&mut events);
                ctx.request_repaint();
            } else {
                kept.push(event);
            }
            continue;
        };
        // A button reached with Tab keeps the keys that work on it.
        let widget_key = matches!(
            press.token,
            Some(Token::Key(
                Key::Space
                    | Key::Enter
                    | Key::Tab
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::ArrowLeft
                    | Key::ArrowRight
            ))
        );
        let rest = events.split_off(length);
        let press_events = std::mem::replace(&mut events, rest);
        let used = !(focused.is_some() && widget_key) && handle_press(ctx, viewer, press);
        if used {
            ctx.request_repaint();
        } else {
            kept.extend(press_events);
        }
        if ctx.memory(|m| m.has_focus(egui::Id::new(sidebar::FILTER_ID))) {
            // The filter was just focused: what follows is typed into it.
            break;
        }
        if viewer.hunk_key.is_some()
            || viewer.visual_key.is_some()
            || viewer.unfold
            || viewer.copy_lines > 0
        {
            // These act where the cursor is now, before any further key.
            viewer.vim.later = std::mem::take(&mut events);
            ctx.request_repaint();
        }
    }
    kept.append(&mut events);
    ctx.input_mut(|i| i.events = kept);
    if viewer.vim.pending() {
        let wait = (viewer.vim.deadline - now).max(0.0);
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
}

/// Act on one key press. Returns whether it was used.
fn handle_press(ctx: &egui::Context, viewer: &mut Viewer, press: Press) -> bool {
    // Ctrl+[ is Escape in Vim.
    let escape = matches!(press.token, Some(Token::Key(Key::Escape)))
        || press.ctrl && press.token == Some(Token::Symbol('['));
    if viewer.show_shortcuts {
        return help_press(viewer, press, escape);
    }
    if press.repeat && (escape || press.token == Some(Token::Key(Key::Y)) && !press.ctrl) {
        // Held a little too long: copying again would replace what was copied,
        // and leaving again would drop the filter as well.
        return true;
    }
    if escape {
        if viewer.vim.pending() {
            viewer.vim.cancel();
            return true;
        }
        if viewer.visual.is_some() {
            viewer.visual_key = Some(visual::Key::Leave);
            return true;
        }
        // Drop a filter that was kept with Enter.
        if !viewer.file_filter.is_empty() {
            viewer.file_filter.clear();
            keys::reveal_this_frame(ctx);
            return true;
        }
        return false;
    }
    let plain = !press.ctrl && !press.alt;
    let deadline = ctx.input(|i| i.time) + PREFIX_SECONDS;
    if let Some(prefix) = viewer.vim.prefix.take() {
        let count = viewer.vim.count.take();
        // Whatever the key, it belonged to the prefix and does nothing else.
        after_prefix(ctx, viewer, prefix, count, press);
        return true;
    }
    if plain
        && let Some(Token::Symbol(digit)) = press.token
        && let Some(digit) = digit.to_digit(10)
        && (digit > 0 || viewer.vim.count.is_some())
    {
        let count = viewer.vim.count.unwrap_or(0) * 10 + digit;
        viewer.vim.count = Some(count.min(MAX_COUNT));
        viewer.vim.deadline = deadline;
        return true;
    }
    let prefix = match (press.token, press.ctrl) {
        (Some(Token::Key(Key::W)), true) if !press.shift && !press.alt => Some(Prefix::Window),
        (Some(Token::Key(Key::G)), false) if plain && !press.shift => Some(Prefix::G),
        (Some(Token::Key(Key::Z)), false) if plain && !press.shift => Some(Prefix::Z),
        (Some(Token::Key(Key::Y)), false) if plain && !press.shift && viewer.visual.is_none() => {
            Some(Prefix::Yank)
        }
        (Some(Token::Symbol(']')), false) => Some(Prefix::Next),
        (Some(Token::Symbol('[')), false) => Some(Prefix::Previous),
        _ => None,
    };
    if prefix.is_some() {
        viewer.vim.prefix = prefix;
        viewer.vim.deadline = deadline;
        return true;
    }
    let count = viewer.vim.count.take();
    let staging = matches!(
        press.token,
        Some(Token::Key(Key::Space | Key::S | Key::X | Key::Enter))
    );
    if !staging {
        viewer.vim.last_staged = None;
    }
    command(ctx, viewer, count, press)
}

fn help_press(viewer: &mut Viewer, press: Press, escape: bool) -> bool {
    let plain = !press.ctrl && !press.alt;
    match press.token {
        _ if escape => viewer.show_shortcuts = false,
        Some(Token::Symbol('?') | Token::Key(Key::F1 | Key::Q)) if plain => {
            viewer.show_shortcuts = false;
        }
        Some(Token::Key(Key::J | Key::ArrowDown)) if plain => viewer.help_scroll -= 40.0,
        Some(Token::Key(Key::K | Key::ArrowUp)) if plain => viewer.help_scroll += 40.0,
        Some(Token::Key(Key::D)) if press.ctrl => viewer.help_scroll -= 200.0,
        Some(Token::Key(Key::U)) if press.ctrl => viewer.help_scroll += 200.0,
        // The other keys would act on what the list covers.
        Some(_) => return !press.ctrl,
        None => return false,
    }
    true
}

fn after_prefix(
    ctx: &egui::Context,
    viewer: &mut Viewer,
    prefix: Prefix,
    count: Option<u32>,
    press: Press,
) {
    let Some(Token::Key(key)) = press.token.filter(|_| !press.alt) else {
        return;
    };
    let times = i64::from(count.unwrap_or(1));
    match (prefix, key) {
        (Prefix::Window, Key::H | Key::ArrowLeft | Key::T) if !press.shift => {
            focus(ctx, viewer, Pane::Diff)
        }
        (Prefix::Window, Key::L | Key::ArrowRight | Key::B) if !press.shift => {
            focus(ctx, viewer, Pane::Files)
        }
        (Prefix::Window, Key::W | Key::P) => {
            let other = match viewer.vim.pane {
                Pane::Files => Pane::Diff,
                Pane::Diff => Pane::Files,
            };
            focus(ctx, viewer, other);
        }
        _ if press.ctrl => {}
        (Prefix::G, Key::G) if !press.shift => match viewer.vim.pane {
            Pane::Files => nth_row(ctx, viewer, times as usize),
            Pane::Diff => {
                let line = count.map(|n| n as usize);
                viewer.motions.push(Motion::Top(line));
            }
        },
        (Prefix::Z, Key::Z) => viewer.motions.push(Motion::Place(Place::Center)),
        (Prefix::Z, Key::T) => viewer.motions.push(Motion::Place(Place::Top)),
        (Prefix::Z, Key::B) => viewer.motions.push(Motion::Place(Place::Bottom)),
        (Prefix::Z, Key::A) if !press.shift && viewer.vim.pane == Pane::Files => {
            if let Some(ListRow::Folder(folder)) = viewer.list_cursor(ctx) {
                toggle_folder(ctx, viewer, folder);
            }
        }
        (Prefix::Z, Key::O | Key::A) if !press.shift => unfold(ctx, viewer),
        (Prefix::Z, Key::R) if press.shift => viewer.settings.full = true,
        (Prefix::Z, Key::M) if press.shift => viewer.settings.full = false,
        (Prefix::Next, Key::C) => viewer.motions.push(Motion::Changes(times)),
        (Prefix::Previous, Key::C) => viewer.motions.push(Motion::Changes(-times)),
        (Prefix::Yank, Key::Y) if viewer.vim.pane == Pane::Diff => {
            viewer.copy_lines = times as usize
        }
        _ => {}
    }
}

fn focus(ctx: &egui::Context, viewer: &mut Viewer, pane: Pane) {
    if viewer.comparison.is_some() && viewer.selected.is_some() {
        viewer.vim.pane = pane;
        if pane == Pane::Files {
            keys::reveal_this_frame(ctx);
        }
    }
}

/// Open the closed folder holding the selection, or the fold under the cursor.
fn unfold(ctx: &egui::Context, viewer: &mut Viewer) {
    match viewer.vim.pane {
        Pane::Files => match viewer.list_cursor(ctx) {
            Some(ListRow::Folder(folder)) => {
                if !viewer.folder_is_open(ctx, &folder) {
                    toggle_folder(ctx, viewer, folder);
                }
            }
            _ => _ = viewer.open_closed_folder(ctx),
        },
        Pane::Diff => viewer.unfold = true,
    }
}

fn toggle_folder(ctx: &egui::Context, viewer: &mut Viewer, folder: FolderKey) {
    if !viewer.toggle_folder(ctx, folder) {
        viewer.toasts.info("Folders stay open while filtering");
    }
}

fn go_to(ctx: &egui::Context, viewer: &mut Viewer, row: Option<ListRow>) {
    match row {
        Some(ListRow::File(index)) => select(ctx, viewer, Some(index)),
        Some(ListRow::Folder(folder)) => viewer.select_folder(ctx, folder),
        None => {}
    }
}

/// Move the cursor of the file list, over folders as well as files.
fn step_rows(ctx: &egui::Context, viewer: &mut Viewer, times: i64) {
    let rows = viewer.list_rows(ctx);
    let cursor = viewer.list_cursor(ctx);
    let position = cursor.and_then(|cursor| rows.iter().position(|row| *row == cursor));
    let last = rows.len().saturating_sub(1) as i64;
    let next = match position {
        Some(position) => position as i64 + times,
        None if times > 0 => times - 1,
        None => last + times + 1,
    };
    let next = next.clamp(0, last) as usize;
    if position != Some(next) {
        go_to(ctx, viewer, rows.get(next).cloned());
    }
}

/// Move from file to file, passing over open folders.
fn step_files(ctx: &egui::Context, viewer: &mut Viewer, times: i64) {
    let mut order = viewer.keyboard_order(ctx);
    if let Some(ListRow::Folder((staged, path))) = viewer.list_cursor(ctx)
        && viewer.folder.is_some()
    {
        // From a folder: down into it if it is open, else past it.
        let files = viewer.folder_files(staged, &path);
        let open = viewer.folder_is_open(ctx, &(staged, path));
        if let Some(first) = order.iter().position(|index| files.contains(index)) {
            let first = first as i64;
            let next = first + times - i64::from(open && times > 0);
            if next >= 0 {
                let next = (next as usize).min(order.len() - 1);
                select(ctx, viewer, Some(order[next]));
            }
        }
        return;
    }
    if times < 0 {
        order.reverse();
    }
    let position = viewer.keyboard_position(&order);
    let steps = times.unsigned_abs() as usize;
    let next = match position {
        Some(position) => position + steps,
        None if times > 0 => steps - 1,
        None => 0,
    };
    if next != position.unwrap_or(usize::MAX) {
        let index = order.get(next.min(order.len().saturating_sub(1))).copied();
        if order.get(position.unwrap_or(usize::MAX)).copied() != index {
            select(ctx, viewer, index);
        }
    }
}

/// Go to the `number`th row of the file list (from 1), or the last one.
fn nth_row(ctx: &egui::Context, viewer: &mut Viewer, number: usize) {
    let rows = viewer.list_rows(ctx);
    let index = number.clamp(1, rows.len().max(1)) - 1;
    go_to(ctx, viewer, rows.get(index).cloned());
}

fn command(ctx: &egui::Context, viewer: &mut Viewer, count: Option<u32>, press: Press) -> bool {
    let Some(token) = press.token else {
        return false;
    };
    let working_tree = viewer.comparison.as_ref().is_some_and(|c| c.working_tree);
    let diff = viewer.vim.pane == Pane::Diff;
    let plain = !press.ctrl && !press.alt;
    let times = i64::from(count.unwrap_or(1));
    let shift = press.shift;
    if viewer.visual.is_some() && visual_command(ctx, viewer, count, press) {
        return true;
    }
    match token {
        Token::Symbol('?') | Token::Key(Key::F1) if plain => viewer.show_shortcuts = true,
        _ if viewer.comparison.is_none() => return false,
        Token::Symbol('/') if plain => focus_filter(ctx, viewer),
        Token::Key(Key::F) if press.ctrl && !press.alt => focus_filter(ctx, viewer),

        // Through the shown file, from either pane.
        Token::Symbol('}') if plain => viewer.motions.push(Motion::Paragraphs(times)),
        Token::Symbol('{') if plain => viewer.motions.push(Motion::Paragraphs(-times)),
        Token::Key(Key::J) if press.ctrl && !press.alt => {
            viewer.motions.push(Motion::Paragraphs(times));
        }
        Token::Key(Key::K) if press.ctrl && !press.alt => {
            viewer.motions.push(Motion::Paragraphs(-times));
        }
        Token::Key(Key::J) if press.alt && !press.ctrl => {
            viewer.motions.push(Motion::Changes(times));
        }
        Token::Key(Key::K) if press.alt && !press.ctrl => {
            viewer.motions.push(Motion::Changes(-times));
        }
        Token::Key(Key::ArrowDown) if press.alt => viewer.motions.push(Motion::Changes(times)),
        Token::Key(Key::ArrowUp) if press.alt => viewer.motions.push(Motion::Changes(-times)),
        Token::Key(Key::N) if plain && !shift => viewer.motions.push(Motion::Changes(times)),
        Token::Key(Key::P) if plain && !shift => viewer.motions.push(Motion::Changes(-times)),
        Token::Key(Key::N) if plain => viewer.motions.push(Motion::Changes(-times)),
        Token::Key(Key::D) if press.ctrl => viewer.motions.push(Motion::HalfPages(times)),
        Token::Key(Key::U) if press.ctrl => viewer.motions.push(Motion::HalfPages(-times)),
        Token::Key(Key::E) if press.ctrl => viewer.motions.push(Motion::Scroll(times)),
        Token::Key(Key::Y) if press.ctrl => viewer.motions.push(Motion::Scroll(-times)),
        Token::Key(Key::PageDown) if plain => viewer.motions.push(Motion::Pages(times)),
        Token::Key(Key::PageUp) if plain => viewer.motions.push(Motion::Pages(-times)),

        // The file list.
        Token::Key(Key::ArrowDown) if plain && !diff => step_rows(ctx, viewer, times),
        Token::Key(Key::ArrowUp) if plain && !diff => step_rows(ctx, viewer, -times),
        Token::Key(Key::J) if plain && !shift && !diff => step_rows(ctx, viewer, times),
        Token::Key(Key::K) if plain && !shift && !diff => step_rows(ctx, viewer, -times),

        // Files, from either pane.
        Token::Key(Key::ArrowDown) if plain => step_files(ctx, viewer, times),
        Token::Key(Key::ArrowUp) if plain => step_files(ctx, viewer, -times),
        Token::Key(Key::J) if plain && shift => step_files(ctx, viewer, times),
        Token::Key(Key::K) if plain && shift => step_files(ctx, viewer, -times),
        Token::Key(Key::Tab) if plain && (working_tree || !diff) => {
            // Keep egui from moving keyboard focus to the first widget.
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            if !diff && let Some(ListRow::Folder(folder)) = viewer.list_cursor(ctx) {
                if !press.repeat {
                    toggle_folder(ctx, viewer, folder);
                }
                return true;
            }
            let next = viewer.comparison.as_ref().and_then(|c| {
                keys::other_section_first(c, &viewer.sidebar_order(), viewer.selected)
            });
            select(ctx, viewer, next);
        }

        // Actions. Holding a key down never repeats them, nor does a count.
        Token::Key(Key::Space | Key::S) if plain && (token != Token::Key(Key::S) || !shift) => {
            if !press.repeat && count.is_none() {
                stage_file(ctx, viewer);
            }
        }
        Token::Key(Key::X) if plain && !shift && working_tree => {
            if !press.repeat && count.is_none() && may_stage(ctx, viewer) {
                viewer.hunk_key = Some(HunkAction::Stage);
            }
        }
        Token::Key(Key::C) if plain && !shift => {
            if !press.repeat {
                viewer.hunk_key = Some(HunkAction::Copy);
            }
        }
        Token::Key(Key::O) if plain && !shift => {
            if !press.repeat {
                viewer.hunk_key = Some(HunkAction::Open);
            }
        }

        // Select text. From the file list, in the diff shown.
        Token::Key(Key::V) if plain => {
            if !press.repeat {
                focus(ctx, viewer, Pane::Diff);
                let kind = if shift { Kind::Lines } else { Kind::Chars };
                viewer.visual_key = Some(visual::Key::Toggle(kind));
            }
        }

        // The focused pane.
        Token::Key(Key::J) if plain => viewer.motions.push(Motion::Lines(times)),
        Token::Key(Key::K) if plain => viewer.motions.push(Motion::Lines(-times)),
        Token::Key(Key::G) if plain && shift => match (diff, count) {
            (true, Some(line)) => viewer.motions.push(Motion::Top(Some(line as usize))),
            (true, None) => viewer.motions.push(Motion::Bottom),
            (false, count) => nth_row(ctx, viewer, count.map_or(usize::MAX, |n| n as usize)),
        },
        Token::Key(Key::H) if plain && !shift => {
            if diff {
                scroll_sideways(viewer, -times);
            } else {
                viewer.close_folder(ctx);
            }
        }
        Token::Key(Key::L) if plain && !shift => {
            if diff {
                scroll_sideways(viewer, times);
            } else if let Some(ListRow::Folder(folder)) = viewer.list_cursor(ctx) {
                if viewer.folder_is_open(ctx, &folder) {
                    step_rows(ctx, viewer, 1);
                } else {
                    toggle_folder(ctx, viewer, folder);
                }
            } else if !viewer.open_closed_folder(ctx) && !press.repeat {
                focus(ctx, viewer, Pane::Diff);
            }
        }
        Token::Key(Key::Enter) if plain => {
            if diff {
                viewer.unfold = true;
            } else if !press.repeat && count.is_none() {
                stage_file(ctx, viewer);
            }
        }
        Token::Symbol('0' | '^') if plain && diff => viewer.sideways = Some(Sideways::Start),
        Token::Symbol('$') if plain && diff => viewer.sideways = Some(Sideways::End),
        _ => return false,
    }
    true
}

/// Act on a key that means something else while text is selected. Returns
/// whether it did; the others move the cursor as usual.
fn visual_command(
    ctx: &egui::Context,
    viewer: &mut Viewer,
    count: Option<u32>,
    press: Press,
) -> bool {
    let Some(token) = press.token.filter(|_| !press.ctrl && !press.alt) else {
        return false;
    };
    let chars = viewer
        .visual
        .as_ref()
        .is_some_and(|visual| visual.kind == Kind::Chars);
    let times = i64::from(count.unwrap_or(1));
    let step = |viewer: &mut Viewer, step| {
        // Whole lines have no use for a column: `h` and `l` scroll instead.
        if chars {
            viewer.motions.push(Motion::Text(step));
        }
        chars
    };
    match token {
        Token::Key(Key::Y) => viewer.visual_key = Some(visual::Key::Copy),
        Token::Key(Key::O) => viewer.visual_key = Some(visual::Key::Swap),
        Token::Key(Key::ArrowDown) => viewer.motions.push(Motion::Lines(times)),
        Token::Key(Key::ArrowUp) => viewer.motions.push(Motion::Lines(-times)),
        Token::Key(Key::ArrowLeft) | Token::Key(Key::H) => {
            if !step(viewer, Step::Columns(-times)) {
                scroll_sideways(viewer, -times);
            }
        }
        Token::Key(Key::ArrowRight) | Token::Key(Key::L) => {
            if !step(viewer, Step::Columns(times)) {
                scroll_sideways(viewer, times);
            }
        }
        Token::Key(Key::W) => _ = step(viewer, Step::Words(times)),
        Token::Key(Key::B) => _ = step(viewer, Step::Words(-times)),
        Token::Key(Key::E) => _ = step(viewer, Step::WordEnds(count.unwrap_or(1))),
        Token::Symbol('0') => return step(viewer, Step::LineStart),
        Token::Symbol('^') => return step(viewer, Step::FirstText),
        Token::Symbol('$') => return step(viewer, Step::LineEnd),
        Token::Key(Key::S | Key::X) => {
            // Staging acts on whole changes or files, not on what is selected.
            viewer
                .toasts
                .info("A selection can only be copied. Press Esc, then stage");
        }
        // These would change the file, or act on something else.
        Token::Key(Key::Tab) => ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None)),
        Token::Key(Key::Space | Key::C) => {}
        Token::Key(Key::J | Key::K) if press.shift => {}
        _ => return false,
    }
    true
}

fn scroll_sideways(viewer: &mut Viewer, times: i64) {
    let before = match viewer.sideways {
        Some(Sideways::Columns(columns)) => columns,
        _ => 0,
    };
    viewer.sideways = Some(Sideways::Columns(before + SIDEWAYS_COLUMNS * times));
}

fn focus_filter(ctx: &egui::Context, viewer: &Viewer) {
    let id = egui::Id::new(sidebar::FILTER_ID);
    // Select a filter that was kept, so that typing replaces it.
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let end = egui::text::CCursor::new(viewer.file_filter.chars().count());
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            end,
        )));
    state.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

/// Whether a staging key may act now. If not, says why.
fn may_stage(ctx: &egui::Context, viewer: &mut Viewer) -> bool {
    let Some(index) = viewer.selected else {
        return false;
    };
    // In the list, only what is highlighted there may be staged.
    let hidden = viewer.vim.pane == Pane::Files;
    let reason = if hidden && matches!(viewer.list_cursor(ctx), Some(ListRow::Folder(_))) {
        "The list is on a folder: Enter stages all of it, l goes into it"
    } else if hidden && viewer.in_closed_folder(ctx, index) {
        "The selected file is in a closed section: open it with l first"
    } else if hidden && !viewer.sidebar_order().contains(&index) {
        "The filter hides the selected file"
    } else if let Some((path, staged)) = viewer.vim.last_staged.clone()
        && viewer.selected_key() == Some((path, !staged))
    {
        // The view followed the last file to the other section, where the
        // same key would undo what it just did.
        viewer.vim.last_staged = None;
        if staged {
            "That was the last one. Press again to stage it back"
        } else {
            "That was the last one. Press again to unstage it"
        }
    } else {
        return true;
    };
    viewer.toasts.info(reason);
    false
}

/// Stage or unstage the file shown or, in the file list, the folder the cursor
/// is on.
fn stage_file(ctx: &egui::Context, viewer: &mut Viewer) {
    if viewer.vim.pane == Pane::Files
        && let Some(ListRow::Folder(folder)) = viewer.list_cursor(ctx)
    {
        viewer.stage_folder(ctx, &folder);
        return;
    }
    if !may_stage(ctx, viewer) {
        return;
    }
    if let Some(index) = viewer.selected {
        viewer.toggle_staging(&[index]);
        if viewer.staging_pending && viewer.advance_to.is_none() {
            viewer.vim.last_staged = viewer.selected_key();
        }
    }
}

/// Show the keys typed so far of an unfinished command, with what can follow,
/// or that text is being selected.
pub fn pending_keys(ctx: &egui::Context, viewer: &Viewer) {
    let (typed, hint) = match &viewer.visual {
        _ if viewer.show_shortcuts => return,
        _ if viewer.vim.pending() => (viewer.vim.typed(), viewer.vim.hint()),
        Some(visual) => (
            match visual.kind {
                Kind::Chars => "VISUAL".to_owned(),
                Kind::Lines => "VISUAL LINE".to_owned(),
            },
            "y copy · o other end · Esc",
        ),
        None => return,
    };
    egui::Area::new(egui::Id::new("pending_keys"))
        .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(20.0, -64.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.horizontal(|ui| {
                        let accent = theme::palette(ui.visuals().dark_mode).accent;
                        let typed = egui::RichText::new(typed);
                        ui.label(typed.monospace().strong().color(accent));
                        if !hint.is_empty() {
                            ui.weak(hint);
                        }
                    });
                });
        });
}

type Section = (&'static str, &'static [(&'static str, &'static str)]);

/// Shortcut list shown in the overlay, in two columns.
const SHORTCUTS: [&[Section]; 2] = [
    &[
        (
            "Panes",
            &[
                ("Ctrl+W  h / l", "Focus the diff / the file list"),
                ("Ctrl+W  w", "Focus the other one"),
                ("Esc", "Cancel an unfinished command"),
            ],
        ),
        (
            "File list",
            &[
                ("j / k  or  ↓ / ↑", "Next / previous row"),
                ("gg / G", "First / last row"),
                ("Tab", "Fold / unfold the folder"),
                ("Enter or Space", "Stage / unstage file or folder"),
                ("h / l", "Close / open, l goes to the diff"),
            ],
        ),
        (
            "Files, from anywhere",
            &[
                ("J / K", "Next / previous file"),
                ("↓ / ↑", "The same, in the diff"),
                ("Tab", "Other section, unless on a folder"),
                ("Space or s", "Stage / unstage the file"),
                ("/ or Ctrl+F", "Filter (Enter keeps, Esc clears)"),
                ("Ctrl+Shift+C", "Copy the file's path"),
            ],
        ),
        (
            "Window",
            &[
                ("Ctrl+= / Ctrl+−", "Zoom code in / out"),
                ("Ctrl+0", "Reset code zoom"),
                ("? or F1", "Show / hide this list"),
            ],
        ),
    ],
    &[
        (
            "Through the file, from anywhere",
            &[
                ("} / {", "Next / previous blank line or fold"),
                ("Ctrl+J / Ctrl+K", "The same"),
                ("n / p  or  ]c / [c", "Next / previous change"),
                ("Alt+J / Alt+K", "The same, also Alt+↓ / Alt+↑"),
                ("Ctrl+D / Ctrl+U", "Half a page down / up"),
                ("Ctrl+E / Ctrl+Y", "Scroll down / up"),
            ],
        ),
        (
            "Diff",
            &[
                ("j / k", "Line down / up"),
                ("h / l", "Scroll left / right"),
                ("0 / $", "Start / end of the line"),
                ("gg / G / 42G", "First / last line / line 42"),
                ("zz / zt / zb", "Put the line mid / top / bottom"),
                ("Enter or zo", "Show the folded lines"),
                ("zR / zM", "Full file / changes only"),
                ("yy / 3yy", "Copy the line / three lines"),
            ],
        ),
        (
            "Select text",
            &[
                ("v / V", "Select characters / lines"),
                ("w / b / e", "Next / previous word, word end"),
                ("o", "Go to the other end"),
                ("y or Ctrl+C", "Copy the selection"),
                ("Esc", "Stop selecting"),
            ],
        ),
        (
            "Current change",
            &[
                ("x", "Stage / unstage it"),
                ("c", "Copy it as a patch"),
                ("o", "Open your editor there"),
            ],
        ),
    ],
];

fn shortcut_column(ui: &mut egui::Ui, sections: &[Section]) {
    ui.spacing_mut().interact_size.y = 0.0;
    let accent = theme::palette(ui.visuals().dark_mode).accent;
    for (title, keys) in sections {
        ui.label(egui::RichText::new(*title).color(accent));
        egui::Grid::new(title)
            .num_columns(2)
            .min_col_width(140.0)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                for (keys, action) in *keys {
                    ui.label(egui::RichText::new(*keys).monospace());
                    ui.label(*action);
                    ui.end_row();
                }
            });
        ui.add_space(10.0);
    }
}

/// The keyboard shortcuts overlay. `scroll` is how far to scroll it.
pub fn shortcuts_window(ctx: &egui::Context, open: &mut bool, scroll: f32) {
    let available = ctx.content_rect().size() - egui::vec2(48.0, 110.0);
    let wide = available.x >= 860.0;
    egui::Window::new("Keyboard shortcuts")
        .open(open)
        .collapsible(false)
        .resizable(false)
        .default_height(available.y)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(available.y)
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width() - 12.0);
                    ui.scroll_with_delta(egui::vec2(0.0, scroll));
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    if wide {
                        ui.horizontal_top(|ui| {
                            for (index, column) in SHORTCUTS.into_iter().enumerate() {
                                if index > 0 {
                                    ui.add_space(28.0);
                                }
                                ui.vertical(|ui| shortcut_column(ui, column));
                            }
                        });
                    } else {
                        for column in SHORTCUTS {
                            shortcut_column(ui, column);
                        }
                    }
                    ui.weak("A number before a movement repeats it: 5j, 3}, 2n.");
                    ui.weak("In a text field, all keys type as usual.");
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn token(events: &[egui::Event]) -> (Option<Token>, usize) {
        let (press, length) = read_press(events).unwrap();
        (press.token, length)
    }

    #[test]
    fn symbols_are_read_by_what_they_type() {
        let text = |t: &str| egui::Event::Text(t.into());
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        let brace = Some(Token::Symbol('{'));
        // US: Shift+[ reports either key; German: AltGr+7.
        for events in [
            [key(Key::OpenBracket, shift), text("{")],
            [key(Key::OpenCurlyBracket, shift), text("{")],
            [key(Key::OpenCurlyBracket, none), text("{")],
            [key(Key::Num7, Modifiers::CTRL | Modifiers::ALT), text("{")],
        ] {
            let (press, length) = read_press(&events).unwrap();
            assert_eq!((press.token, length), (brace, 2));
            assert!(!press.ctrl && !press.alt);
        }
        // The key alone, or the text alone.
        assert_eq!(token(&[key(Key::OpenBracket, shift)]), (brace, 1));
        assert_eq!(token(&[text("{")]), (brace, 1));
        // German / is Shift+7 and ? is Shift+ß.
        let slash = [key(Key::Slash, shift), text("/")];
        assert_eq!(token(&slash), (Some(Token::Symbol('/')), 2));
        let dollar = [key(Key::Num4, shift), text("$")];
        assert_eq!(token(&dollar), (Some(Token::Symbol('$')), 2));
        // ü sits where [ is on a US keyboard but is no bracket.
        assert_eq!(token(&[key(Key::OpenBracket, none), text("ü")]), (None, 2));
        // Letters go by key, so other alphabets work too.
        let j = Some(Token::Key(Key::J));
        assert_eq!(token(&[key(Key::J, none), text("j")]), (j, 2));
        assert_eq!(token(&[key(Key::J, none), text("о")]), (j, 2));
        // AltGr+S on a Polish keyboard is not s.
        assert_eq!(token(&[key(Key::S, none), text("ś")]), (None, 2));
        // Two presses in one frame stay two.
        let two = [key(Key::J, none), key(Key::J, none), text("j")];
        assert_eq!(token(&two), (j, 1));
        let space = [key(Key::Space, none), text(" ")];
        assert_eq!(token(&space), (Some(Token::Key(Key::Space)), 2));
    }
}
