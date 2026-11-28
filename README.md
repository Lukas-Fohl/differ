# Differ

## Install
pls don't

```bash
cargo install --path .
```

## Run

Requires Rust (edition 2024; Rust 1.88 or newer), Git, and a working desktop graphics driver. On Linux, install your distribution's development packages for X11, Wayland, xkbcommon and clipboard support. On Debian/Ubuntu these include `pkg-config libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`.

```sh
cargo run -- --repo /path/to/repo
cargo run -- --repo /path/to/repo --branch feature/my-change
cargo run -- --repo /path/to/repo --commit HEAD
cargo run -- --commit abc123
cargo run -- --help
```

Starting Differ with no options reopens the last successfully opened project, or uses the current directory if that project is unavailable. Pass `--repo .` to open the current directory explicitly. With `--branch` or `--commit` alone, the current directory is used. Subdirectories within a repository are accepted. With neither `--branch` nor `--commit`, the app shows staged and unstaged changes and untracked, non-ignored files in the current checkout. Ignored files are excluded. `--branch` and `--commit` are mutually exclusive. Local branches use their short name; remote branches can use a full ref such as `refs/remotes/origin/feature`.

- **Branch:** checked-out `HEAD` → selected branch tip. Choosing the checked-out branch shows no changes.
- **Commit:** first parent → selected commit. A root commit compares with an empty tree; a merge commit compares with its first parent.

Revisions and working-tree changes are loaded at startup. While the app is focused, changes refresh automatically about once a second and immediately when focus returns. The selected file and scroll position are preserved. Open the **Project** menu to reload immediately, browse for a folder, or enter another repository path and choose **Open**. Hover a file or folder and press **+** / **−** to stage or unstage it; double-clicking a file also works. The app never checks out branches, commits, or discards working-tree content.

## Interface

Differ saves the theme, diff layout, context mode, code zoom, sidebar width, tree/list sidebar mode, and last project on this machine. On Linux, the file is `$XDG_CONFIG_HOME/differ/settings` or `~/.config/differ/settings`.

Select a changed file in the collapsible tree. Working-tree files are grouped into **Staged** and **Unstaged** sections; an empty section is dimmed and shows `· 0`. Single-click previews that section’s diff. Use **Stage file** or **Unstage file** above the diff, the **+** / **−** button that appears at the right of a hovered or selected row, or double-click the file; the selection then moves to the next file in that section. All of these preserve its working-tree contents. The button on a directory row (or section header) stages or unstages all changed files beneath it, including nested directories; single-clicking a directory only expands or collapses it. Partially staged files appear in both sections, marked **partial**. Conflicted files must be resolved before using these actions, and staging is disabled while an update is running or auto-refresh is failing (hover the button for the reason).

- **Line counts:** each row shows `+added −removed` (directories and sections show totals; binary files show `bin`). Untracked files up to 1 MiB are counted from their contents.
- **Compact folders / List:** folder chains with a single child folder and no files render as one row such as `src/foo/bar`. **List** in the sidebar header switches to a flat list of full paths; the choice is saved.
- **Filter files…:** type to show only paths containing the text (case-insensitive, literal). Folders without matches are hidden and matching folders expand while filtering. Use **×** to clear. The filter survives refreshes and is cleared when opening another repository.
- **Right-click** a file for Stage/Unstage, **Copy path**, **Copy file name**, and **Open containing folder** (Finder/Explorer on macOS/Windows). Right-click a directory for Stage/Unstage all, Copy path, Open containing folder, and **Expand all / Collapse all**. Drag the sidebar divider to resize it. In **Project**, edit the path or browse with the native folder dialog to switch repositories without restarting. Relative paths in the project field are resolved from `$HOME`.

- **Branch / Commit:** select a local branch to view its latest commit, or choose an older commit by hash and subject. Commits compare with their first parent; root commits compare with an empty tree. History includes merged commits, with **Load more…** after each 100 entries. Selection never checks out a branch or fetches.
- **Branch / Commit filters:** open either dropdown and type to filter by branch name or commit hash/subject. Matching is case-insensitive and literal, including Unicode lowercase characters; regex is not supported. Use **×** to clear. Commit filtering covers loaded history only: **Load more…** remains available even when nothing matches, and the working-tree entry is always shown. Typing does not change the selection. Filters persist across closing the dropdown, selecting revisions, refreshing, and loading more; opening a repository clears both.
- **Working-tree changes (current checkout):** return to staged and unstaged changes regardless of the branch being browsed. Opening a new project starts here; selecting a folder opens it immediately.
- **Auto-refresh / Reload:** refresh working-tree changes, branches, history, and branch comparisons while preserving the current view. Selected historical commits stay fixed. History follows external checkouts unless you explicitly choose a branch. Refresh failures keep the last view visible and temporarily disable staging until recovery. Detached HEAD and repositories without commits are supported. CLI startup targets remain supported, including explicitly supplied remote refs.
- **Inline / Side by side:** one combined diff or aligned old/new columns with shared scrolling. Swipe horizontally or use Shift + mouse wheel over either column to scroll both together.
- **Changes / Full file:** three context lines around each change, or every line including removed content.
- Drag to select visible code text and use the system copy shortcut. The **Copy** menu also copies the path. **Copy old file / Copy new file** copies the complete side, without line numbers or diff markers.
- **Keyboard:** **↑/↓** or **k/j** select the previous/next file (the first file is selected when a comparison opens); **Tab** jumps to the other section; **Space** or **s** stages/unstages the selected file, then selects the next file in the same section; **n/p** or **Alt+↓/↑** jump to the next/previous change; **Ctrl+=** / **Ctrl+−** zoom the code and **Ctrl+0** resets it; **Ctrl+Shift+C** copies the path; **?** or **F1** lists all shortcuts (**Esc** closes). File and change shortcuts are inactive while a text field has focus.
- Horizontal scrolling preserves long lines. Tabs display as four spaces; copied file text retains tabs.

Added/removed lines use both colors and `+`/`−` markers. Binary files and submodules show metadata. Untracked symlinks are listed without following their targets. Non-UTF-8 text is displayed with replacement characters. Files load in a background worker and are cached during the session; only visible rows are rendered. Extremely large files still require memory for their full diff and presentation indices.

## Checks

```sh
cargo fmt --check
cargo check
cargo test
```

The CLI, Git backend, and diff-layout tests use only the Rust standard library and can also run without downloading desktop dependencies:

```sh
rustc --edition=2024 --test src/lib.rs -o /tmp/differ-tests
/tmp/differ-tests
```

Manual desktop checks: edit files and stage/unstage externally while the app is focused; switch away and return; check selection and scroll preservation after file ordering changes. Open the default working-tree view, a changed branch, and a commit; select nested files; try all four layout/context combinations; resize the sidebar/window; scroll long files and long lines; select/copy text; check empty, invalid-revision, binary, rename, deleted-file, untracked-file, and symlink states.

## Current validation limits

Compilation and automated tests run locally. Desktop interaction, including focus events and visual scroll preservation, still requires the manual checks above.

Branch/commit filter checks cover literal and Unicode matching and state preservation across refresh and history loading. Remaining manual desktop checks: dropdown focus, clear buttons, selection with active filters, empty results, and Load more.
