# Differ

## Install
pls don't

```bash
cargo install --path .
```

## Run

Requires Rust (edition 2024; Rust 1.88 or newer), Git, a C compiler (for the bundled Oniguruma regex library), and a desktop graphics driver with OpenGL. On Linux, install your distribution's development packages for X11, Wayland, xkbcommon and clipboard support. On Debian/Ubuntu these include `pkg-config libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`.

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

Revisions and working-tree changes are loaded at startup. While the app is focused, changes refresh automatically about once a second and immediately when focus returns. The window is only redrawn when something changes, and the files next to the selected one are loaded ahead. The selected file and scroll position are preserved. Click the project name at the top of the sidebar to reload immediately, browse for a folder, or enter another repository path and choose **Open**. Hover a file or folder and use its **+** / **−** button to stage or unstage it; double-clicking it also works. The app never checks out branches, commits, or discards working-tree content.

## Interface

Differ saves the theme (System, Light or Dark), diff layout, context mode, whitespace and wrap options, code zoom, sidebar width, tree/list sidebar mode, last project, and up to ten recent projects on this machine. Settings files from earlier versions keep their light/dark choice. On Linux, the file is `$XDG_CONFIG_HOME/differ/settings` or `~/.config/differ/settings`.

Select a changed file in the collapsible tree. Working-tree files are grouped into **Staged** and **Unstaged** sections; an empty section is dimmed and shows `0`. Single-click previews that section’s diff. Use **Stage file** or **Unstage file** above the diff, the **+** / **−** button that appears at the right of a hovered or selected row, or double-click the file; the selection then moves to the next file in that section. All of these preserve its working-tree contents. The button on a directory row (or section header) stages or unstages all changed files beneath it, including nested directories; double-clicking a directory does the same. Click the arrow to the left of a directory or section to expand or collapse it. Partially staged files appear in both sections, marked **◐** (hover for details). In a narrow sidebar the marker, then the line counts, are hidden before a file name is shortened. Conflicted files must be resolved before using these actions, and staging is disabled while an update is running or auto-refresh is failing (hover the button for the reason).

- **Line counts:** each row shows `+added −removed` (directories and sections show totals; binary files show `bin`). Untracked files up to 1 MiB are counted from their contents.
- **Compact folders / List:** folder chains with a single child folder and no files render as one row such as `src/foo/bar`. **Tree / List** in the sidebar header switches between folders and a flat list of full paths; the choice is saved.
- **Filter files…:** type to show only paths containing the text (case-insensitive, literal). Folders without matches are hidden and matching folders expand while filtering. Use **×** to clear. The filter survives refreshes and is cleared when opening another repository.
- **Right-click** a file for Stage/Unstage, **Open in editor**, **Copy as patch**, **Copy path**, **Copy file name**, and **Open containing folder** (Finder/Explorer on macOS/Windows). Right-click a directory for Stage/Unstage all, Copy path, Open containing folder, and **Expand all / Collapse all**. Drag the sidebar divider to resize it. Click the project name to edit the path or browse with the native folder dialog to switch repositories without restarting. Relative paths in the project field are resolved from `$HOME`.

- **Project name / Recent:** opening the menu at the top of the sidebar selects the whole path so typing replaces it. **Recent** lists successfully opened projects, most recent first; the current one is marked and folders that no longer exist are dimmed. **Clear recent** empties the list. Drop a folder onto the window to open it; dropping a file opens its containing folder.
- **Branch / Commit:** select a local branch to view its latest commit (the checked-out branch is listed first and marked **● current**), or choose an older commit by hash and subject. Commit rows show the author and a relative date; hover for the full hash, author, local date, and subject. Commits compare with their first parent; root commits compare with an empty tree. History includes merged commits, with **Load more…** after each 100 entries. Selection never checks out a branch or fetches.
- **Branch / Commit filters:** open either dropdown and type to filter by branch name or commit hash/subject/author. Matching is case-insensitive and literal, including Unicode lowercase characters; regex is not supported. Use **×** to clear. Commit filtering covers loaded history only: **Load more…** remains available even when nothing matches, and the working-tree entry is always shown. Typing does not change the selection. Filters persist across closing the dropdown, selecting revisions, refreshing, and loading more; opening a repository clears both.
- **Working-tree changes (current checkout):** return to staged and unstaged changes regardless of the branch being browsed. Opening a new project starts here; selecting a folder opens it immediately.
- **Auto-refresh / Reload:** refresh working-tree changes, branches, history, and branch comparisons while preserving the current view. Selected historical commits stay fixed. History follows external checkouts unless you explicitly choose a branch. Refresh failures keep the last view visible and temporarily disable staging until recovery. Detached HEAD and repositories without commits are supported. CLI startup targets remain supported, including explicitly supplied remote refs.
- **Inline / Side by side:** one combined diff or aligned old/new columns with shared scrolling. Swipe horizontally or use Shift + mouse wheel over either column to scroll both together.
- **Changes / Full file:** three context lines around each change, or every line including removed content.
- **Collapsed context:** in Changes mode, click a `··· N unchanged lines ···` row to show the hidden lines; for long gaps, **↓ 20** / **↑ 20** reveal 20 lines below the previous change or above the next one. The row also names the nearest preceding function or section header, using Git's default rule (a line starting with a letter, `_` or `$`). Revealed lines reset when the file's diff changes or a project is opened.
- **Ignore whitespace** (View menu): reload diffs with `git diff -w`, so lines differing only in whitespace appear unchanged (showing the new text, which **Copy → Old version** then also copies). Files with only whitespace changes show their contents with a note.
- **Wrap lines** (View menu): soft-wrap long lines at the pane width instead of scrolling horizontally. Line numbers stay beside the first visual line.
- **Highlighting:** code is syntax-highlighted by file extension, file name or first line (dark and light palettes follow the theme). Old and new text are highlighted separately so multi-line comments and strings stay correct. In paired removed/added lines, the changed words get a stronger background in both layouts. Files over 1 MB and lines over 2000 bytes are shown without syntax colors; large files are colored shortly after they appear.
- **Comparison line:** the toolbar always states what is compared, e.g. `HEAD (main @ a1b2c3d) → Working tree`, `main @ a1b2c3d → feature/x @ 9f8e7d6`, or `a1b2c3d^ → a1b2c3d "subject"`. When the full line does not fit, a short form such as `HEAD → Working tree` or `main → feature/x` is shown; hover for the full text. The Branch and revision pickers size to their labels (up to about 30% of the toolbar each) and elide long names with `…`; hover for the full name. Side-by-side column headings name each side (**HEAD** / **Index**, **Index** / **Working tree**, **HEAD** / branch, `<commit>^` / `<commit>`).
- **Diff header:** the file name and its folder (the folder truncates first), with **Copy**, **Open** and **Stage file / Unstage file** pinned right (Copy and Open move to the second row in a narrow pane). Hover the file name for the full path and, for working-tree changes, which side is shown (`Staged: HEAD → index` or `Unstaged: index → working tree`). Below: status (Added, Deleted, Renamed from …), `+added −removed` counts, and the Inline / Side by side and Changes / Full file toggles, which wrap group by group on narrow windows.
- **Change blocks:** hover a change block (a run of added/removed lines) for its buttons, at the right of its first visible row: **Open** (**o**) opens your editor at that line, **Copy** (**c**) copies the change as a patch, and in working-tree diffs **Stage hunk** (**x**; **Unstage hunk** in the Staged section) stages it. While the file list is focused, the block last reached with **n/p** shows its buttons too. The keys act on the block the cursor is in.
- **Hunk staging:** Only that block changes in the index (`git apply --cached`, or `--reverse` to unstage); the working tree and the rest of the index are untouched, and the selection and scroll position stay. The patch is rebuilt from a fresh, whitespace-sensitive diff, and is refused if the file changed since it was shown. Works in every layout/context/wrap mode, for files without a final newline, CRLF files and staged renames. Untracked, new and deleted files have a single block, so it stages the whole file. Unavailable (hover for why) while **Ignore whitespace** is on, for conflicted files, type changes, non-UTF-8 text, and while staging is running or auto-refresh is failing; binary files have no blocks.
- **Change overview:** when the diff is taller than the pane, a strip beside the scrollbar marks added and removed lines and the visible region. Click or drag on it to jump there.
- **No changes:** a clean working tree or identical revisions show a centered panel with **Compare with a branch or commit…** (opens the revision picker), **Back to working-tree changes** for revision comparisons, and up to five recent projects to open.
- **View menu:** code zoom (−, +, Reset; also Ctrl+= / Ctrl+− / Ctrl+0), **Ignore whitespace**, **Wrap lines**, and theme. **System** follows the operating system's light/dark setting, or dark if it is unknown.
- Drag to select visible code text and use the system copy shortcut. The **Copy** menu above the diff copies the path (Ctrl+Shift+C), the file's changes as a patch (`git diff` with three context lines), or the complete old or new version without line numbers or diff markers. **Open** opens the working-tree file with the system default application, or with `DIFFER_EDITOR` when set, e.g. `DIFFER_EDITOR='code -g {file}:{line}'`; `{line}` is the first changed line and the file is appended when `{file}` is absent.
- **Notifications:** copy confirmations appear briefly in the bottom-right corner. Errors from staging, auto-refresh, copying a patch, or opening an editor stay until dismissed; an auto-refresh error offers **Retry**. Errors opening a comparison still fill the diff pane.
- **Keyboard:** Vim-style, and listed in the app with **?** or **F1**. The keyboard acts on one of two panes, the file list or the diff; the diff has an accent border and a highlighted cursor line while it is focused. Clicking a pane focuses it too.

  | Keys | Action |
  | --- | --- |
  | **Ctrl+W** then **h** / **l** / **w** | Focus the file list / the diff / the other one (Ctrl may stay held; any other key, Esc or 5 seconds cancels) |
  | **File list** | |
  | **j** / **k** | Next / previous file |
  | **gg** / **G** | First / last file |
  | **h** | Close the folder around the file, then the one around that |
  | **l** | Open a closed folder, else go to the diff |
  | **Enter** | Stage / unstage the file, like **Space** |
  | **Diff** | |
  | **j** / **k** | Line down / up |
  | **h** / **l**, **0** / **$** | Scroll sideways, to the start / end of the line |
  | **gg** / **G** / **42G** | First line / last line / line 42 |
  | **zz** / **zt** / **zb** | Put the cursor line in the middle / at the top / at the bottom |
  | **Enter** or **zo** | Show the folded lines under the cursor |
  | **zR** / **zM** | Full file / changes only |
  | **yy** / **3yy** | Copy the line / three lines |
  | **v** / **V** | Select characters / whole lines, from the cursor or the character last clicked. Move with the keys above, or by **h**/**l**, **w**/**b**/**e**, **0**/**^**/**$** within the text; **o** goes to the other end, **y** or **Ctrl+C** copies, **Esc** stops. Folded lines in between are copied too, and side by side only one side is selected |
  | **From either pane** | |
  | **}** / **{** or **Ctrl+J** / **Ctrl+K** | Next / previous blank line or fold |
  | **n** / **p**, **]c** / **[c**, **Alt+J** / **Alt+K** or **Alt+↓** / **Alt+↑** | Next / previous change |
  | **Ctrl+D** / **Ctrl+U**, **Page Down** / **Page Up** | Half a page / a page down / up |
  | **Ctrl+E** / **Ctrl+Y** | Scroll by a line |
  | **↓** / **↑** or **J** / **K** | Next / previous file |
  | **Tab** | Other section (Staged, Unstaged) |
  | **Space** or **s** | Stage / unstage the file, then select the next one in the section |
  | **x** | Stage / unstage the change under the cursor, then go to the next one. After the last one of all, the first press only warns that the next would undo it |
  | **c** / **o** | Copy the change as a patch / open the file in your editor there |
  | **/** or **Ctrl+F** | Filter files: **Enter** returns to the list and keeps the filter, **Esc** clears it |
  | **Ctrl+=** / **Ctrl+−** / **Ctrl+0** | Zoom the code in / out / reset |
  | **Ctrl+Shift+C** | Copy the file's path |

  A number before a movement repeats it (**5j**, **3}**). While a text field has focus, keys type as usual, and **Ctrl+W** deletes a word. Until the diff has a cursor, **x**, **c** and **o** act on the first change in view.
- Without wrapping, horizontal scrolling preserves long lines; the scroll range follows the widest line shown in the current layout, so short diffs have no horizontal scrollbar. The line-number gutter is sized for the file's largest line number. Tabs display as four spaces; copied file text retains tabs.

Added/removed lines use both colors and `+`/`−` markers. Binary files and submodules show metadata. Untracked symlinks are listed without following their targets. Non-UTF-8 text is displayed with replacement characters. Files load in a background worker and are cached during the session; only visible rows are rendered. Extremely large files still require memory for their full diff and presentation indices.

## Checks

```sh
cargo fmt --check
cargo check
cargo test
```

`cargo test` also draws the whole window headlessly with [egui_kittest](https://crates.io/crates/egui_kittest) (`src/ui_tests.rs`), from a fixed in-memory comparison; no settings are saved:

- **Layout checks** (no GPU needed): sidebar widgets stay inside the sidebar (no horizontal overflow), no widget or header toggle leaves the window, the View menu button is one line inside the toolbar, and the toolbar is at most two rows at 700 px. Checked at 941×1140, 1900×1100 and 700×700, in side-by-side mode, in the empty state, and with the sidebar dragged to its widest.
- **Glyph check:** every non-ASCII character in a string or char literal under `src/` (→ ↑ ↓ ● − × …) must have a glyph in the proportional font after `install_fonts`.
- **Snapshots:** rendered with wgpu (a CPU adapter such as lavapipe is preferred when installed) at 1 pixel per point and compared with the PNGs in `tests/snapshots/`: working tree at the three sizes, side by side + Full file, the No changes state, and the light theme. A mismatch writes `<name>.new.png` and `<name>.diff.png` next to the snapshot (ignored by Git). After an intended visual change, regenerate and commit the images:

```sh
UPDATE_SNAPSHOTS=1 cargo test snapshots
```

Snapshot rendering needs a working Vulkan, Metal, DX12 or GL driver; results from different drivers may differ by a few pixels.

The CLI, Git backend, and diff-layout tests use only the Rust standard library and can also run without downloading desktop dependencies:

```sh
rustc --edition=2024 --test src/lib.rs -o /tmp/differ-tests
/tmp/differ-tests
```

Manual desktop checks: edit files and stage/unstage externally while the app is focused; switch away and return; check selection and scroll preservation after file ordering changes. Open the default working-tree view, a changed branch, and a commit; select nested files; try all four layout/context combinations; resize the sidebar/window; scroll long files and long lines; select/copy text; check empty, invalid-revision, binary, rename, deleted-file, untracked-file, and symlink states.

## Current validation limits

Compilation and automated tests run locally. Desktop interaction, including focus events and visual scroll preservation, still requires the manual checks above.

Branch/commit filter checks cover literal and Unicode matching and state preservation across refresh and history loading. Remaining manual desktop checks: dropdown focus, clear buttons, selection with active filters, empty results, and Load more.

## Looks

**View > Look** switches between two styles, each with a light and a dark theme:

- **Garden** (default): every changed file is a plant in a meadow above the code. It is taller the more lines were added (on a logarithmic scale), has fallen leaves for removed lines, is a bud while unstaged and blooms once staged. Deleted files are wilted, and a stump once staged. Which flower a file gets has no meaning, but stays the same. The bee sits at the open file; click a plant to open it, hover for its path and counts. **Keep it low** leaves more room for the code, which short windows and large changesets do by themselves.
- **Plain:** neutral greys.

The artwork is drawn by `tools/garden_art.py`, which bakes it into `assets/garden`. It needs Python and a headless Chromium, but only when changing the artwork.

## Fonts

The Garden look uses [Cabin](https://github.com/impallari/Cabin) and [Comfortaa](https://github.com/googlefonts/comfortaa), the Plain look [Inter](https://github.com/rsms/inter), and code uses [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono). They are bundled in `assets/fonts` under the SIL Open Font License.
