# Feature roadmap

Suggested priorities for upcoming improvements:

1. **Auto-refresh — implemented** — Refresh working-tree and index changes while focused, and refresh on focus return, preserving file selection and scroll position. Branch/history updates and failure recovery are covered by automated tests; desktop interaction still needs manual validation.
2. **Stage selected hunks — implemented** — Stage or unstage individual change blocks instead of entire files (hover button, **h**, or Actions → Stage hunk at top), making it easier to split unrelated edits into separate commits. Patches are rebuilt from a fresh diff and applied with `git apply --cached`; covered by tests for separated, adjacent and top-of-file blocks, missing final newlines, CRLF, partially staged files and staged renames. Disabled while Ignore whitespace is on. Selecting individual lines within a block remains a future enhancement.
3. **Search and filter — implemented** — Filter the sidebar by file path and search within the displayed diff.
4. **Keyboard navigation — implemented** — Move between files and change blocks, with shortcuts for staging and unstaging files and hunks.
5. **Branch and commit filtering — implemented** — Filter local branches by name and loaded commits by hash or subject. Filters persist across refresh and Load more. Dropdown interaction still needs manual desktop validation. Author/date display and searching unloaded history remain future enhancements.
6. **Commit creation** — Enter a commit message and commit staged changes, with a clear summary of what is included.

Next priority: commit creation.
