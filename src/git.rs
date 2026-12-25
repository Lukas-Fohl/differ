use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Branch(String),
    Commit(String),
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSummary {
    pub id: String,
    pub short_id: String,
    pub subject: String,
    pub author: String,
    /// Author time in seconds since the Unix epoch.
    pub time: i64,
    /// Author time formatted in the local time zone, e.g. `2026-11-28 14:03`.
    pub date: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branches {
    pub local: Vec<String>,
    pub current: Option<String>,
}

pub fn branches(repo: &Path) -> Result<Branches, String> {
    let raw = checked(
        repo,
        &[
            arg("for-each-ref"),
            arg("--sort=refname"),
            arg("--format=%(refname:short)"),
            arg("refs/heads/"),
        ],
    )?;
    let current = git(
        repo,
        &[
            arg("symbolic-ref"),
            arg("--quiet"),
            arg("--short"),
            arg("HEAD"),
        ],
    )?;
    Ok(Branches {
        local: String::from_utf8_lossy(&raw)
            .lines()
            .map(str::to_owned)
            .collect(),
        current: current
            .status
            .success()
            .then(|| String::from_utf8_lossy(&current.stdout).trim().to_owned()),
    })
}

/// Ref identities used to avoid reloading unchanged history during polling.
pub fn refs_snapshot(repo: &Path) -> Result<Vec<u8>, String> {
    let mut refs = checked(
        repo,
        &[
            arg("for-each-ref"),
            arg("--sort=refname"),
            arg("--format=%(refname) %(objectname)"),
            arg("refs/heads/"),
            arg("refs/remotes/"),
        ],
    )?;
    refs.extend(checked(repo, &[arg("rev-parse"), arg("--git-dir")])?);
    let head = git(repo, &[arg("rev-parse"), arg("--verify"), arg("HEAD")])?;
    refs.extend(head.stdout);
    let symbolic = git(repo, &[arg("symbolic-ref"), arg("--quiet"), arg("HEAD")])?;
    refs.extend(symbolic.stdout);
    Ok(refs)
}

/// Everything a refresh depends on, cheap enough to take every second. Two
/// equal snapshots mean that no diff can have changed (apart from Git
/// configuration, which callers cover with an occasional full refresh).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub refs: Vec<u8>,
    /// Per changed path: its `git status` entry, which names the HEAD and
    /// index contents, and the working-tree file's metadata.
    pub files: HashMap<PathBuf, Vec<u8>>,
}

impl Snapshot {
    /// Whether every diff of `path` is the same in both snapshots.
    pub fn same_file(&self, other: &Self, path: &Path) -> bool {
        let stamp = self.files.get(path);
        stamp.is_some() && stamp == other.files.get(path)
    }
}

/// Take a [`Snapshot`]; changed files are included only for the working tree.
/// `repo` must be the root of the checkout.
pub fn snapshot(repo: &Path, working_tree: bool) -> Result<Snapshot, String> {
    std::thread::scope(|scope| {
        let refs = scope.spawn(|| refs_snapshot(repo));
        let files = if working_tree {
            status_stamps(repo)?
        } else {
            HashMap::new()
        };
        Ok(Snapshot {
            refs: join(refs)?,
            files,
        })
    })
}

fn join<T>(thread: std::thread::ScopedJoinHandle<'_, Result<T, String>>) -> Result<T, String> {
    thread
        .join()
        .unwrap_or_else(|_| Err("a repository task failed unexpectedly".into()))
}

fn status_stamps(repo: &Path) -> Result<HashMap<PathBuf, Vec<u8>>, String> {
    let raw = checked(
        repo,
        &[
            arg("status"),
            arg("--porcelain=v2"),
            arg("-z"),
            arg("--untracked-files=all"),
            arg("--find-renames"),
        ],
    )?;
    let mut stamps = HashMap::new();
    let mut fields = nul_fields(&raw);
    while let Some(entry) = fields.next() {
        // Fields before the path, which may itself contain spaces.
        let (skip, renamed) = match entry[0] {
            b'1' => (8, false),
            b'2' => (9, true),
            b'u' => (10, false),
            b'?' => (1, false),
            _ => continue,
        };
        let path = entry
            .splitn(skip + 1, |byte| *byte == b' ')
            .nth(skip)
            .ok_or("malformed NUL-delimited status from git")?;
        let path = path_from_bytes(path);
        let mut stamp = entry.to_vec();
        if renamed {
            stamp.push(0);
            stamp.extend(fields.next().unwrap_or_default());
        }
        stamp.push(0);
        stamp.extend(file_stamp(&repo.join(&path)).into_bytes());
        stamps.insert(path, stamp);
    }
    Ok(stamps)
}

/// Metadata that changes whenever a file's contents are written.
fn file_stamp(path: &Path) -> String {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return "missing".into();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{} {} {}.{} {}.{}",
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    format!("{} {:?}", metadata.len(), metadata.modified().ok())
}

pub fn commit_history(
    repo: &Path,
    source: &str,
    skip: usize,
    limit: usize,
) -> Result<Vec<CommitSummary>, String> {
    let tip = match resolve(repo, source) {
        Ok(tip) => tip,
        Err(error) => {
            if source == "HEAD" {
                let branches = branches(repo)?;
                if branches
                    .current
                    .is_some_and(|name| !branches.local.contains(&name))
                {
                    return Ok(Vec::new());
                }
            }
            return Err(error);
        }
    };
    let raw = checked(
        repo,
        &[
            arg("log"),
            arg("--date-order"),
            arg("--no-show-signature"),
            arg("--format=%H%x00%h%x00%an%x00%at%x00%ad%x00%s"),
            arg("--date=format-local:%Y-%m-%d %H:%M"),
            arg(&format!("--skip={skip}")),
            arg(&format!("--max-count={limit}")),
            arg(&tip),
            arg("--"),
        ],
    )?;
    parse_history(&String::from_utf8_lossy(&raw))
}

/// Parse `log` output with NUL-separated hash, short hash, author, Unix time,
/// formatted date and subject. The subject is last so it may contain anything.
fn parse_history(text: &str) -> Result<Vec<CommitSummary>, String> {
    text.lines()
        .map(|line| {
            let parts: Vec<_> = line.splitn(6, '\0').collect();
            let [id, short_id, author, time, date, subject] = parts[..] else {
                return Err("Malformed commit history".into());
            };
            Ok(CommitSummary {
                id: id.into(),
                short_id: short_id.into(),
                subject: subject.into(),
                author: author.into(),
                time: time.parse().unwrap_or(0),
                date: date.into(),
            })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub repo: PathBuf,
    pub old: String,
    pub new: String,
    pub label: String,
    pub working_tree: bool,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: PathBuf,
    pub old_path: PathBuf,
    pub status: String,
    pub untracked: bool,
    pub staged: bool,
    /// Added/removed line counts, when Git (or the untracked file) provides them cheaply.
    pub stat: Option<DiffStat>,
}

/// Per-file change size as reported by `git diff --numstat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffStat {
    Lines { added: u32, removed: u32 },
    Binary,
}

/// Untracked files larger than this are listed without a line count.
const UNTRACKED_STAT_LIMIT: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub rows: Vec<DiffLine>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
    pub kind: LineKind,
}

#[derive(Copy, Eq, PartialEq, Clone, Debug)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    Note,
}

fn git(repo: &Path, args: &[OsString]) -> Result<Output, String> {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_COUNT", "0")
        .output()
        .map_err(|e| format!("could not run git: {e}"))
}

fn checked(repo: &Path, args: &[OsString]) -> Result<Vec<u8>, String> {
    let out = git(repo, args)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "git {} failed: {}",
            display_args(args),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn display_args(args: &[OsString]) -> String {
    args.iter()
        .map(|s| s.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

fn arg(s: &str) -> OsString {
    OsString::from(s)
}

fn resolve(repo: &Path, name: &str) -> Result<String, String> {
    let expr = format!("{name}^{{commit}}");
    let bytes = checked(
        repo,
        &[
            arg("rev-parse"),
            arg("--verify"),
            arg("--end-of-options"),
            arg(&expr),
        ],
    )?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

pub fn normalize_repo(repo: &Path) -> Result<PathBuf, String> {
    let bytes = checked(repo, &[arg("rev-parse"), arg("--show-toplevel")])?;
    let root = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    Ok(path_from_bytes(root))
}

fn short_hash(repo: &Path, hash: &str) -> Result<String, String> {
    let bytes = checked(repo, &[arg("rev-parse"), arg("--short=12"), arg(hash)])?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

fn diff_flags() -> Vec<OsString> {
    vec![
        arg("--no-ext-diff"),
        arg("--no-textconv"),
        arg("--no-color"),
        arg("--submodule=short"),
        arg("--no-relative"),
        arg("--output-indicator-new=+"),
        arg("--output-indicator-old=-"),
        arg("--output-indicator-context= "),
    ]
}

fn nul_fields(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|b| *b == 0).filter(|part| !part.is_empty())
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes.to_vec()))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// An earlier comparison whose line counts can be reused for files that have
/// not changed since.
#[derive(Clone, Copy)]
pub struct Known<'a> {
    pub comparison: &'a Comparison,
    pub before: &'a Snapshot,
    pub now: &'a Snapshot,
}

impl Known<'_> {
    /// Copy known counts into `files`; returns the entries without one.
    fn fill(&self, files: &mut [ChangedFile]) -> Vec<usize> {
        let old: HashMap<_, _> = self
            .comparison
            .files
            .iter()
            .map(|file| ((&file.path, file.staged), file))
            .collect();
        let mut unknown = Vec::new();
        for (index, file) in files.iter_mut().enumerate() {
            let earlier = old.get(&(&file.path, file.staged)).filter(|old| {
                old.old_path == file.old_path
                    && old.status == file.status
                    && old.untracked == file.untracked
                    && self.before.same_file(self.now, &file.path)
            });
            match earlier {
                Some(earlier) => file.stat = earlier.stat,
                None => unknown.push(index),
            }
        }
        unknown
    }
}

/// With more files than this to count, count all instead of naming each one.
const COUNT_BY_PATH_LIMIT: usize = 100;

/// The files of one diff with their line counts.
fn changed_files(
    repo: &Path,
    old: Option<&str>,
    new: Option<&str>,
    staged: bool,
    known: Option<Known>,
) -> Result<Vec<ChangedFile>, String> {
    let (mut files, stats) = std::thread::scope(|scope| {
        let all = known
            .is_none()
            .then(|| scope.spawn(|| numstat(repo, old, new, staged, &[])));
        let mut files = file_statuses(repo, old, new, staged)?;
        let stats = match (all, known) {
            (Some(all), _) => join(all)?,
            (None, Some(known)) => {
                let unknown = known.fill(&mut files);
                if unknown.is_empty() {
                    return Ok((files, None));
                }
                let mut paths = Vec::new();
                if unknown.len() <= COUNT_BY_PATH_LIMIT {
                    for &index in &unknown {
                        let file = &files[index];
                        paths.push(literal_pathspec(&file.path));
                        if file.old_path != file.path {
                            paths.push(literal_pathspec(&file.old_path));
                        }
                    }
                }
                let stats = numstat(repo, old, new, staged, &paths)?;
                for index in unknown {
                    files[index].stat = stats.get(&files[index].path).copied();
                }
                return Ok((files, None));
            }
            (None, None) => unreachable!("counts are either known or requested"),
        };
        Ok::<_, String>((files, Some(stats)))
    })?;
    if let Some(stats) = stats {
        for file in &mut files {
            file.stat = stats.get(&file.path).copied();
        }
    }
    Ok(files)
}

fn file_statuses(
    repo: &Path,
    old: Option<&str>,
    new: Option<&str>,
    staged: bool,
) -> Result<Vec<ChangedFile>, String> {
    let mut args = vec![
        arg("diff"),
        arg("--name-status"),
        arg("-z"),
        arg("--find-renames"),
    ];
    args.extend(diff_flags());
    if staged {
        args.push(arg("--cached"));
    }
    if let (Some(old), Some(new)) = (old, new) {
        args.extend([arg(old), arg(new)]);
    }
    args.push(arg("--"));
    let raw = checked(repo, &args)?;
    let fields: Vec<&[u8]> = nul_fields(&raw).collect();
    let mut i = 0;
    let mut files = Vec::new();
    while i < fields.len() {
        let status = String::from_utf8_lossy(fields[i]).into_owned();
        i += 1;
        let code = status.as_bytes().first().copied().unwrap_or(b'?');
        if code == b'R' || code == b'C' {
            if i + 1 >= fields.len() {
                return Err("malformed NUL-delimited rename status from git".into());
            }
            let old_path = path_from_bytes(fields[i]);
            let path = path_from_bytes(fields[i + 1]);
            i += 2;
            files.push(ChangedFile {
                path,
                old_path,
                status,
                untracked: false,
                staged,
                stat: None,
            });
        } else {
            if i >= fields.len() {
                return Err("malformed NUL-delimited status from git".into());
            }
            let path = path_from_bytes(fields[i]);
            i += 1;
            files.push(ChangedFile {
                path: path.clone(),
                old_path: path,
                status,
                untracked: false,
                staged,
                stat: None,
            });
        }
    }
    Ok(files)
}

/// Line counts of a diff, limited to `paths` unless that is empty.
fn numstat(
    repo: &Path,
    old: Option<&str>,
    new: Option<&str>,
    staged: bool,
    paths: &[OsString],
) -> Result<HashMap<PathBuf, DiffStat>, String> {
    let mut args = vec![
        arg("diff"),
        arg("--numstat"),
        arg("-z"),
        arg("--find-renames"),
    ];
    args.extend(diff_flags());
    if staged {
        args.push(arg("--cached"));
    }
    if let (Some(old), Some(new)) = (old, new) {
        args.extend([arg(old), arg(new)]);
    }
    args.push(arg("--"));
    args.extend_from_slice(paths);
    parse_numstat(&checked(repo, &args)?)
}

/// Parse `git diff --numstat -z`, keyed by the new path of each entry.
fn parse_numstat(raw: &[u8]) -> Result<HashMap<PathBuf, DiffStat>, String> {
    let fields: Vec<&[u8]> = nul_fields(raw).collect();
    let mut stats = HashMap::new();
    let mut i = 0;
    while i < fields.len() {
        let mut parts = fields[i].splitn(3, |b| *b == b'\t');
        i += 1;
        let (Some(added), Some(removed), Some(mut path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err("malformed NUL-delimited numstat from git".into());
        };
        if path.is_empty() {
            // Renames and copies: an empty path, then the old and new paths.
            if i + 1 >= fields.len() {
                return Err("malformed NUL-delimited rename numstat from git".into());
            }
            path = fields[i + 1];
            i += 2;
        }
        let count = |bytes: &[u8]| std::str::from_utf8(bytes).ok()?.parse::<u32>().ok();
        let stat = match (count(added), count(removed)) {
            (Some(added), Some(removed)) => DiffStat::Lines { added, removed },
            _ if added == b"-" && removed == b"-" => DiffStat::Binary,
            _ => return Err("malformed line counts in numstat from git".into()),
        };
        stats.insert(path_from_bytes(path), stat);
    }
    Ok(stats)
}

/// Count lines of a small regular untracked file; larger files and symlinks have no count.
fn untracked_stat(path: &Path) -> Option<DiffStat> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > UNTRACKED_STAT_LIMIT {
        return None;
    }
    let content = std::fs::read(path).ok()?;
    if content.contains(&0) {
        return Some(DiffStat::Binary);
    }
    let newlines = content.iter().filter(|b| **b == b'\n').count();
    let partial = usize::from(!content.is_empty() && !content.ends_with(b"\n"));
    Some(DiffStat::Lines {
        added: u32::try_from(newlines + partial).unwrap_or(u32::MAX),
        removed: 0,
    })
}

fn untracked_files(repo: &Path, known: Option<Known>) -> Result<Vec<ChangedFile>, String> {
    let raw = checked(
        repo,
        &[
            arg("ls-files"),
            arg("--others"),
            arg("--exclude-standard"),
            arg("-z"),
        ],
    )?;
    let mut files: Vec<_> = nul_fields(&raw)
        .map(|path| {
            let path = path_from_bytes(path);
            ChangedFile {
                stat: None,
                path: path.clone(),
                old_path: path,
                status: "A".to_owned(),
                untracked: true,
                staged: false,
            }
        })
        .collect();
    let uncounted = match known {
        Some(known) => known.fill(&mut files),
        None => (0..files.len()).collect(),
    };
    for index in uncounted {
        files[index].stat = untracked_stat(&repo.join(&files[index].path));
    }
    Ok(files)
}

pub fn compare(repo: &Path, target: Target) -> Result<Comparison, String> {
    compare_root(normalize_repo(repo)?, target, None)
}

/// [`compare`] for `repo` already known to be the root of the checkout,
/// reusing line counts of `known` for files that did not change.
pub fn compare_root(
    repo: PathBuf,
    target: Target,
    known: Option<Known>,
) -> Result<Comparison, String> {
    let (old, new, label) = match target {
        Target::Worktree => return compare_working_tree(repo, known),
        Target::Branch(branch) => {
            let head = resolve(&repo, "HEAD")?;
            let refname = if branch.starts_with("refs/") {
                branch.clone()
            } else {
                format!("refs/heads/{branch}")
            };
            let target = resolve(&repo, &refname)?;
            (head, target, branch)
        }
        Target::Commit(commit) => {
            let new = resolve(&repo, &commit)?;
            let parents = checked(
                &repo,
                &[
                    arg("rev-list"),
                    arg("--parents"),
                    arg("-n"),
                    arg("1"),
                    arg(&new),
                ],
            )?;
            let parent = String::from_utf8_lossy(&parents)
                .split_whitespace()
                .nth(1)
                .map(str::to_owned);
            let old = match parent {
                Some(p) => p,
                None => String::from_utf8_lossy(&checked(
                    &repo,
                    &[arg("hash-object"), arg("-t"), arg("tree"), arg("--stdin")],
                )?)
                .trim()
                .to_owned(),
            };
            (old, new, commit)
        }
    };
    let (files, old_short, new_short) = std::thread::scope(|scope| {
        let files = scope.spawn(|| changed_files(&repo, Some(&old), Some(&new), false, None));
        let old_short = scope.spawn(|| short_hash(&repo, &old));
        let new_short = short_hash(&repo, &new)?;
        Ok::<_, String>((join(files)?, join(old_short)?, new_short))
    })?;
    Ok(Comparison {
        label: format!("{old_short} → {new_short} ({label})"),
        repo,
        old,
        new,
        working_tree: false,
        files,
    })
}

fn compare_working_tree(repo: PathBuf, known: Option<Known>) -> Result<Comparison, String> {
    let (branch, files) = std::thread::scope(|scope| {
        let branch = scope.spawn(|| {
            checked(
                &repo,
                &[arg("symbolic-ref"), arg("--short"), arg("-q"), arg("HEAD")],
            )
        });
        let untracked = scope.spawn(|| untracked_files(&repo, known));
        let staged = scope.spawn(|| changed_files(&repo, None, None, true, known));
        let mut files = changed_files(&repo, None, None, false, known)?;
        files.extend(join(untracked)?);
        files.extend(join(staged)?);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let branch = join(branch).map_or_else(
            |_| "detached HEAD".to_owned(),
            |name| String::from_utf8_lossy(&name).trim().to_owned(),
        );
        Ok::<_, String>((branch, files))
    })?;
    Ok(Comparison {
        repo,
        old: "INDEX".to_owned(),
        new: "WORKTREE".to_owned(),
        label: format!("Working-tree changes · {branch}"),
        working_tree: true,
        files,
    })
}

fn literal_pathspec(path: &Path) -> OsString {
    let mut s = OsString::from(":(literal)");
    s.push(path.as_os_str());
    s
}

/// Change only the index entries represented by this file; never modify the worktree.
pub fn toggle_staging(repo: &Path, file: &ChangedFile) -> Result<(), String> {
    toggle_staging_files(repo, std::slice::from_ref(file))
}

/// Stage or unstage a group in one Git operation, including both paths of renames.
pub fn toggle_staging_files(repo: &Path, files: &[ChangedFile]) -> Result<(), String> {
    let Some(first) = files.first() else {
        return Ok(());
    };
    if files.iter().any(|file| file.staged != first.staged) {
        return Err("Choose files from a single staging section".into());
    }
    let mut paths = Vec::new();
    for file in files {
        paths.push(literal_pathspec(&file.path));
        if file.old_path != file.path {
            paths.push(literal_pathspec(&file.old_path));
        }
    }
    paths.sort();
    paths.dedup();
    let mut conflict_args = vec![arg("ls-files"), arg("--unmerged"), arg("-z"), arg("--")];
    conflict_args.extend(paths.clone());
    if !checked(repo, &conflict_args)?.is_empty() {
        return Err(
            "Resolve merge conflicts in the selected files before staging or unstaging them."
                .into(),
        );
    }
    let mut args = if first.staged {
        let source = match resolve(repo, "HEAD") {
            Ok(head) => head,
            Err(error) => {
                let b = branches(repo)?;
                if !b.current.is_some_and(|name| !b.local.contains(&name)) {
                    return Err(error);
                }
                String::from_utf8_lossy(&checked(
                    repo,
                    &[arg("hash-object"), arg("-t"), arg("tree"), arg("--stdin")],
                )?)
                .trim()
                .to_owned()
            }
        };
        vec![
            arg("restore"),
            arg("--staged"),
            arg(&format!("--source={source}")),
            arg("--"),
        ]
    } else {
        vec![arg("add"), arg("--all"), arg("--")]
    };
    args.extend(paths);
    checked(repo, &args).map(|_| ())
}

/// Context lines around a change block in a staging patch, as `git diff` uses.
const HUNK_CONTEXT: usize = 3;

/// Why the change blocks of `file` cannot be staged or unstaged one by one,
/// if they cannot.
pub fn hunk_staging_unavailable(file: &ChangedFile) -> Option<&'static str> {
    if file.status.starts_with('U') {
        Some("Resolve merge conflicts first")
    } else if file.status.starts_with('T') {
        Some("The file type changed; stage the whole file")
    } else {
        None
    }
}

/// Stage one change block of an unstaged file, or unstage one of a staged
/// file, leaving the rest of the index and the working tree untouched.
///
/// `shown` are the rows the block was chosen from: the file's diff as loaded
/// without ignoring whitespace (so every line of both sides is present), and
/// `block` a range of them from [`crate::patch::change_blocks`]. The diff is
/// read again and must still match `shown`, so a stale view never stages
/// something other than what was displayed. Unstaged blocks are applied to
/// the index with `git apply --cached`; staged ones are removed from it with
/// `git apply --cached --reverse`, so each patch is based on the index side.
///
/// New (including untracked) and deleted files have one block spanning the
/// whole file, so their block is staged like the file itself.
pub fn stage_change_block(
    c: &Comparison,
    index: usize,
    shown: &[DiffLine],
    block: std::ops::Range<usize>,
) -> Result<(), String> {
    if !c.working_tree {
        return Err("Only working-tree changes can be staged".into());
    }
    let file = c
        .files
        .get(index)
        .ok_or_else(|| format!("file index {index} is out of range"))?;
    if let Some(reason) = hunk_staging_unavailable(file) {
        return Err(reason.into());
    }
    let stale = || "The file changed since it was shown; try again".to_owned();
    let lines = shown.get(block.clone()).ok_or_else(stale)?;
    if !lines
        .iter()
        .any(|l| matches!(l.kind, LineKind::Added | LineKind::Removed))
    {
        return Err(stale());
    }
    if file.untracked || file.status.starts_with('A') || file.status.starts_with('D') {
        if crate::patch::change_blocks(shown) != [block] {
            return Err(stale());
        }
        return toggle_staging_files(&c.repo, std::slice::from_ref(file));
    }
    let mut conflict_args = vec![arg("ls-files"), arg("--unmerged"), arg("-z"), arg("--")];
    conflict_args.push(literal_pathspec(&file.path));
    if !checked(&c.repo, &conflict_args)?.is_empty() {
        return Err("Resolve merge conflicts first".into());
    }
    let bytes = checked(
        &c.repo,
        &whole_file_diff_args(c, file, LoadOptions::default()),
    )?;
    let body = bytes
        .windows(4)
        .position(|w| w == b"\n@@ ")
        .map_or(bytes.len(), |i| i + 1);
    if std::str::from_utf8(&bytes[body..]).is_err() {
        return Err("This file is not UTF-8 text; stage the whole file instead".into());
    }
    if parse_patch(&String::from_utf8_lossy(&bytes))?.rows != shown {
        return Err(stale());
    }
    // Renames keep their new path in the index, so both sides name it.
    let mut patch = b"diff --git ".to_vec();
    patch.extend(quoted_patch_path("a/", &file.path));
    patch.push(b' ');
    patch.extend(quoted_patch_path("b/", &file.path));
    patch.extend(b"\n--- ");
    patch.extend(quoted_patch_path("a/", &file.path));
    patch.extend(b"\n+++ ");
    patch.extend(quoted_patch_path("b/", &file.path));
    patch.push(b'\n');
    patch.extend(crate::patch::block_hunk(shown, block, file.staged, HUNK_CONTEXT).into_bytes());
    let mut args = vec![arg("apply"), arg("--cached"), arg("--whitespace=nowarn")];
    if file.staged {
        args.push(arg("--reverse"));
    }
    args.push(arg("-"));
    git_with_input(&c.repo, &args, &patch)
        .map_err(|error| format!("Could not apply the hunk: {error}"))
}

/// `prefix` and `path` as a C-style quoted patch file name, which Git
/// accepts for any path, including ones with spaces, quotes or newlines.
fn quoted_patch_path(prefix: &str, path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().replace('\\', "/").into_bytes();
    let mut out = vec![b'"'];
    for &byte in prefix.as_bytes().iter().chain(&bytes) {
        match byte {
            b'"' => out.extend(b"\\\""),
            b'\\' => out.extend(b"\\\\"),
            b'\n' => out.extend(b"\\n"),
            b'\t' => out.extend(b"\\t"),
            0x20..=0x7e => out.push(byte),
            _ => out.extend(format!("\\{byte:03o}").into_bytes()),
        }
    }
    out.push(b'"');
    out
}

/// Run Git with `input` on standard input; fail with its error output.
fn git_with_input(repo: &Path, args: &[OsString], input: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_COUNT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run git: {e}"))?;
    let written = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(input))
        .transpose();
    let out = child
        .wait_with_output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        written.map_err(|e| format!("could not write to git: {e}"))?;
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Options that change how a single file's diff is computed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LoadOptions {
    /// Pass `--ignore-all-space` (`-w`), so whitespace-only edits are context.
    pub ignore_whitespace: bool,
}

/// `git diff` arguments for one tracked file with every line as context.
fn whole_file_diff_args(c: &Comparison, file: &ChangedFile, options: LoadOptions) -> Vec<OsString> {
    let mut args = vec![arg("diff")];
    args.extend(diff_flags());
    args.extend([
        arg("--find-renames"),
        arg("--full-index"),
        arg("--unified=2147483647"),
    ]);
    if options.ignore_whitespace {
        args.push(arg("--ignore-all-space"));
    }
    if file.staged {
        args.push(arg("--cached"));
    }
    if !c.working_tree {
        args.extend([arg(&c.old), arg(&c.new)]);
    }
    args.push(arg("--"));
    if file.old_path != file.path {
        args.push(literal_pathspec(&file.old_path));
    }
    args.push(literal_pathspec(&file.path));
    args
}

pub fn load_file(c: &Comparison, index: usize) -> Result<FileDiff, String> {
    load_file_with(c, index, LoadOptions::default())
}

pub fn load_file_with(
    c: &Comparison,
    index: usize,
    options: LoadOptions,
) -> Result<FileDiff, String> {
    let file = c
        .files
        .get(index)
        .ok_or_else(|| format!("file index {index} is out of range"))?;
    if file.untracked {
        let path = c.repo.join(&file.path);
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("could not inspect {}: {e}", file.path.display()))?;
        if metadata.file_type().is_symlink() {
            return Ok(FileDiff {
                rows: Vec::new(),
                summary: Some("Untracked symbolic link (contents not followed)".into()),
            });
        }
        let content = std::fs::read(&path)
            .map_err(|e| format!("could not read {}: {e}", file.path.display()))?;
        if content.contains(&0) {
            return Ok(FileDiff {
                rows: Vec::new(),
                summary: Some("Untracked binary file contents omitted".into()),
            });
        }
        let mut rows = full_file_rows(&content);
        for row in &mut rows {
            if row.kind == LineKind::Context {
                row.kind = LineKind::Added;
                row.old = None;
            }
        }
        let summary = if rows.is_empty() {
            Some("Empty untracked file".into())
        } else {
            None
        };
        return Ok(FileDiff { rows, summary });
    }
    let bytes = checked(&c.repo, &whole_file_diff_args(c, file, options))?;
    let mut diff = parse_patch(&String::from_utf8_lossy(&bytes))?;
    let mode_only = diff
        .summary
        .as_deref()
        .is_some_and(|s| s.contains(" mode "));
    let is_non_text_summary = diff.summary.as_deref().is_some_and(|s| {
        s.lines().any(|line| {
            line.starts_with("Binary files ")
                || line.starts_with("GIT binary patch")
                || line.starts_with("Submodule ")
                || line.starts_with("Subproject commit ")
        })
    });
    let whitespace_only =
        options.ignore_whitespace && diff.rows.is_empty() && diff.summary.is_none();
    if diff.rows.is_empty()
        && !is_non_text_summary
        && file.status != "D"
        && (file.status.starts_with('R') || mode_only || whitespace_only)
    {
        if whitespace_only {
            diff.summary = Some("Only whitespace changed (ignored)".to_owned());
        }
        let content = if c.working_tree && !file.staged {
            std::fs::read(c.repo.join(&file.path)).map_err(|e| e.to_string())?
        } else {
            let mut spec = OsString::from(if file.staged { "" } else { &c.new });
            spec.push(":");
            spec.push(file.path.as_os_str());
            checked(&c.repo, &[arg("show"), spec])?
        };
        if content.contains(&0) {
            diff.summary = Some("Binary file contents omitted".to_owned());
        } else {
            diff.rows = full_file_rows(&content);
        }
    }
    Ok(diff)
}

/// The unified diff of one file, with Git's default three context lines.
pub fn file_patch(c: &Comparison, index: usize) -> Result<String, String> {
    let file = c
        .files
        .get(index)
        .ok_or_else(|| format!("file index {index} is out of range"))?;
    let mut args = vec![arg("diff")];
    args.extend(diff_flags());
    args.extend([arg("--find-renames"), arg("--binary")]);
    if file.untracked {
        args.extend([arg("--no-index"), arg("--"), arg("/dev/null")]);
        args.push(file.path.clone().into_os_string());
        // `--no-index` exits with 1 when the inputs differ.
        let out = git(&c.repo, &args)?;
        return match out.status.code() {
            Some(0 | 1) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            _ => Err(format!(
                "git {} failed: {}",
                display_args(&args),
                String::from_utf8_lossy(&out.stderr).trim()
            )),
        };
    }
    if file.staged {
        args.push(arg("--cached"));
    }
    if !c.working_tree {
        args.extend([arg(&c.old), arg(&c.new)]);
    }
    args.push(arg("--"));
    if file.old_path != file.path {
        args.push(literal_pathspec(&file.old_path));
    }
    args.push(literal_pathspec(&file.path));
    let bytes = checked(&c.repo, &args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn full_file_rows(content: &[u8]) -> Vec<DiffLine> {
    let text = String::from_utf8_lossy(content);
    let lines: Vec<&str> = text.split_terminator('\n').collect();
    let mut rows: Vec<DiffLine> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| DiffLine {
            old: Some(i + 1),
            new: Some(i + 1),
            text: (*line).to_owned(),
            kind: LineKind::Context,
        })
        .collect();
    if !content.is_empty() && !content.ends_with(b"\n") {
        rows.push(DiffLine {
            old: None,
            new: None,
            text: "\\ No newline at end of file".to_owned(),
            kind: LineKind::Note,
        });
    }
    rows
}

fn parse_patch(patch: &str) -> Result<FileDiff, String> {
    let mut rows = Vec::new();
    let mut summary = Vec::new();
    let mut old_line = 0usize;
    let mut new_line = 0usize;
    let mut in_hunk = false;
    let mut is_submodule = false;
    for line in patch.split_terminator('\n') {
        if line.starts_with("index ") && line.ends_with(" 160000") {
            is_submodule = true;
            summary.push("Submodule change (gitlink)".to_owned());
            continue;
        }
        if line.starts_with("@@") {
            let (old, new) = parse_hunk_header(line)?;
            old_line = old;
            new_line = new;
            in_hunk = true;
            continue;
        }
        if in_hunk {
            if is_submodule {
                if line.starts_with('+') || line.starts_with('-') || line.starts_with(' ') {
                    summary.push(line.to_owned());
                } else {
                    in_hunk = false;
                    collect_summary(line, &mut summary);
                }
            } else if line == "\\ No newline at end of file" {
                rows.push(DiffLine {
                    old: None,
                    new: None,
                    text: line.to_owned(),
                    kind: LineKind::Note,
                });
            } else if let Some(text) = line.strip_prefix('+') {
                rows.push(DiffLine {
                    old: None,
                    new: Some(new_line),
                    text: text.to_owned(),
                    kind: LineKind::Added,
                });
                new_line += 1;
            } else if let Some(text) = line.strip_prefix('-') {
                rows.push(DiffLine {
                    old: Some(old_line),
                    new: None,
                    text: text.to_owned(),
                    kind: LineKind::Removed,
                });
                old_line += 1;
            } else if let Some(text) = line.strip_prefix(' ') {
                rows.push(DiffLine {
                    old: Some(old_line),
                    new: Some(new_line),
                    text: text.to_owned(),
                    kind: LineKind::Context,
                });
                old_line += 1;
                new_line += 1;
            } else if line.starts_with("\\") {
                rows.push(DiffLine {
                    old: None,
                    new: None,
                    text: line.to_owned(),
                    kind: LineKind::Note,
                });
            } else {
                in_hunk = false;
                collect_summary(line, &mut summary);
            }
        } else {
            collect_summary(line, &mut summary);
        }
    }
    Ok(FileDiff {
        rows,
        summary: if summary.is_empty() {
            None
        } else {
            Some(summary.join("\n"))
        },
    })
}

fn collect_summary(line: &str, out: &mut Vec<String>) {
    if line.starts_with("Binary files ")
        || line.starts_with("GIT binary patch")
        || line.starts_with("Subproject commit ")
        || line.starts_with("Submodule ")
        || line.starts_with("old mode ")
        || line.starts_with("new mode ")
        || line.starts_with("new file mode ")
        || line.starts_with("deleted file mode ")
    {
        out.push(line.to_owned());
    }
}

fn parse_hunk_header(line: &str) -> Result<(usize, usize), String> {
    let rest = line
        .strip_prefix("@@ -")
        .ok_or_else(|| format!("invalid hunk header: {line}"))?;
    let (old, rest) = rest
        .split_once(" +")
        .ok_or_else(|| format!("invalid hunk header: {line}"))?;
    let (new, _) = rest
        .split_once(" @@")
        .ok_or_else(|| format!("invalid hunk header: {line}"))?;
    fn start(range: &str) -> Result<usize, String> {
        let n = range.split(',').next().unwrap_or(range);
        n.parse()
            .map_err(|_| format!("invalid hunk line number: {range}"))
    }
    Ok((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Repo(PathBuf);
    impl Repo {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("git-diff-test-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            let repo = Self(path);
            repo.run(&["init", "-q"]);
            repo.run(&["config", "user.email", "test@example.com"]);
            repo.run(&["config", "user.name", "Test"]);
            repo
        }
        fn run(&self, args: &[&str]) -> String {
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
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }
        fn commit(&self, message: &str) -> String {
            self.run(&["add", "-A"]);
            self.run(&["commit", "-qm", message]);
            self.run(&["rev-parse", "HEAD"])
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn history_lists_local_branches_and_pages_only_reachable_commits() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "one").unwrap();
        let first = r.commit("first subject");
        let main = r.run(&["symbolic-ref", "--short", "HEAD"]);
        r.run(&["checkout", "-qb", "side"]);
        fs::write(r.0.join("side"), "side").unwrap();
        let side = r.commit("side subject");
        r.run(&["checkout", "-q", &main]);
        fs::write(r.0.join("file"), "two").unwrap();
        let second = r.commit("second subject");
        let b = branches(&r.0).unwrap();
        assert_eq!(b.current.as_deref(), Some(main.as_str()));
        assert!(b.local.contains(&"side".into()));
        let page = commit_history(&r.0, "HEAD", 0, 1).unwrap();
        assert_eq!(page[0].id, second);
        assert_eq!(page[0].subject, "second subject");
        assert!(second.starts_with(&page[0].short_id));
        assert_eq!(page[0].author, "Test");
        assert!(page[0].time > 1_000_000_000);
        assert_eq!(page[0].date.len(), "2026-11-28 14:03".len());
        assert_eq!(commit_history(&r.0, "HEAD", 1, 1).unwrap()[0].id, first);
        assert!(commit_history(&r.0, "HEAD", 2, 1).unwrap().is_empty());
        assert!(
            !commit_history(&r.0, "HEAD", 0, 100)
                .unwrap()
                .iter()
                .any(|c| c.id == side)
        );
        assert_eq!(
            commit_history(&r.0, "refs/heads/side", 0, 1).unwrap()[0].id,
            side
        );
        r.run(&["checkout", "-q", "--detach"]);
        assert!(branches(&r.0).unwrap().current.is_none());
        assert_eq!(commit_history(&r.0, "HEAD", 0, 1).unwrap()[0].id, second);
        r.run(&["checkout", "-q", "--orphan", "empty"]);
        assert!(commit_history(&r.0, "HEAD", 0, 100).unwrap().is_empty());
    }

    #[test]
    fn parses_history_with_author_time_and_odd_subjects() {
        let parsed =
            parse_history("abc\0ab\0Ana Ñ\x001700000000\x002023-11-14 22:13\0fix: a\0b — c\n")
                .unwrap();
        assert_eq!(
            parsed,
            vec![CommitSummary {
                id: "abc".into(),
                short_id: "ab".into(),
                subject: "fix: a\0b — c".into(),
                author: "Ana Ñ".into(),
                time: 1_700_000_000,
                date: "2023-11-14 22:13".into(),
            }]
        );
        assert_eq!(parse_history("").unwrap(), vec![]);
        assert!(parse_history("abc\0ab\0subject only").is_err());
    }

    #[test]
    fn ignore_whitespace_hides_whitespace_only_edits() {
        let r = Repo::new();
        fs::write(r.0.join("code.txt"), "a\n  b\nc\n").unwrap();
        fs::write(r.0.join("spaces.txt"), "x\ny\n").unwrap();
        r.commit("initial");
        fs::write(r.0.join("code.txt"), "a\n\tb\nc d\n").unwrap();
        fs::write(r.0.join("spaces.txt"), "x \n  y\n").unwrap();
        let c = compare(&r.0, Target::Worktree).unwrap();
        let index = |name: &str| c.files.iter().position(|f| f.path == Path::new(name));
        let changed = |diff: &FileDiff| {
            diff.rows
                .iter()
                .filter(|row| row.kind != LineKind::Context)
                .map(|row| row.text.clone())
                .collect::<Vec<_>>()
        };
        let code = index("code.txt").unwrap();
        assert_eq!(
            changed(&load_file(&c, code).unwrap()),
            vec!["  b", "c", "\tb", "c d"]
        );
        let ignore = LoadOptions {
            ignore_whitespace: true,
        };
        assert_eq!(
            changed(&load_file_with(&c, code, ignore).unwrap()),
            vec!["c", "c d"]
        );
        let spaces = load_file_with(&c, index("spaces.txt").unwrap(), ignore).unwrap();
        assert!(changed(&spaces).is_empty());
        assert_eq!(spaces.rows.len(), 2);
        assert!(spaces.summary.unwrap().contains("whitespace"));
    }

    #[test]
    fn empty_repository_history_and_invalid_source() {
        let r = Repo::new();
        assert!(branches(&r.0).unwrap().local.is_empty());
        assert!(commit_history(&r.0, "HEAD", 0, 100).unwrap().is_empty());
        assert!(commit_history(&r.0, "refs/heads/missing", 0, 100).is_err());
    }

    #[test]
    fn compares_branch_and_commit_with_nul_safe_rename_paths() {
        let r = Repo::new();
        fs::write(r.0.join("before name.txt"), "one\n").unwrap();
        let root_commit = r.commit("initial");
        r.run(&["branch", "base"]);
        fs::rename(r.0.join("before name.txt"), r.0.join("after name.txt")).unwrap();
        fs::write(r.0.join("after name.txt"), "one\ntwo\n").unwrap();
        let commit = r.commit("rename and edit");
        let comparison = compare(&r.0, Target::Commit(commit.clone())).unwrap();
        assert_eq!(comparison.files.len(), 1);
        assert_eq!(comparison.files[0].path, PathBuf::from("after name.txt"));
        assert_eq!(
            comparison.files[0].old_path,
            PathBuf::from("before name.txt")
        );
        let diff = load_file(&comparison, 0).unwrap();
        assert!(
            diff.rows
                .iter()
                .any(|row| row.kind == LineKind::Added && row.text == "two")
        );
        let base = compare(&r.0, Target::Branch("base".into())).unwrap();
        assert_eq!(base.files.len(), 1);
        assert!(base.label.contains("→"));

        let root = compare(&r.0, Target::Commit(root_commit)).unwrap();
        assert_eq!(root.files.len(), 1);
        assert!(
            load_file(&root, 0)
                .unwrap()
                .rows
                .iter()
                .any(|row| row.kind == LineKind::Added && row.text == "one")
        );
    }

    #[test]
    fn normalizes_subdirectory_and_empty_current_branch_comparison() {
        let r = Repo::new();
        fs::create_dir_all(r.0.join("nested/dir")).unwrap();
        fs::write(r.0.join("nested/dir/file"), "x\n").unwrap();
        r.commit("initial");
        let branch = r.run(&["symbolic-ref", "--short", "HEAD"]);
        let comparison = compare(&r.0.join("nested/dir"), Target::Branch(branch)).unwrap();
        assert_eq!(comparison.repo, r.0);
        assert!(comparison.files.is_empty());
    }

    #[test]
    fn worktree_includes_separate_staged_unstaged_and_untracked_changes() {
        let r = Repo::new();
        fs::write(r.0.join("tracked.txt"), "committed\n").unwrap();
        fs::write(r.0.join(".gitignore"), "ignored.txt\n").unwrap();
        r.commit("initial");
        fs::write(r.0.join("tracked.txt"), "staged\n").unwrap();
        r.run(&["add", "tracked.txt"]);
        fs::write(r.0.join("tracked.txt"), "working\n").unwrap();
        fs::write(r.0.join("untracked.txt"), "new\n").unwrap();
        fs::write(r.0.join("ignored.txt"), "ignored\n").unwrap();

        let comparison = compare(&r.0, Target::Worktree).unwrap();
        assert!(comparison.working_tree);
        assert!(comparison.label.contains("Working-tree changes"));
        assert_eq!(comparison.files.len(), 3);
        assert_eq!(comparison.files[0].path, PathBuf::from("tracked.txt"));
        assert!(!comparison.files[0].staged);
        assert!(comparison.files[1].staged);
        let staged_diff = load_file(&comparison, 1).unwrap();
        assert!(
            staged_diff
                .rows
                .iter()
                .any(|l| l.kind == LineKind::Removed && l.text == "committed")
        );
        assert!(
            staged_diff
                .rows
                .iter()
                .any(|l| l.kind == LineKind::Added && l.text == "staged")
        );
        assert!(!staged_diff.rows.iter().any(|l| l.text == "working"));
        assert_eq!(comparison.files[2].path, PathBuf::from("untracked.txt"));
        assert!(comparison.files[2].untracked);
        let diff = load_file(&comparison, 0).unwrap();
        assert!(
            diff.rows
                .iter()
                .any(|line| line.kind == LineKind::Removed && line.text == "staged")
        );
        assert!(
            diff.rows
                .iter()
                .any(|line| line.kind == LineKind::Added && line.text == "working")
        );
        assert!(!diff.rows.iter().any(|line| line.text == "committed"));
        assert!(!diff.rows.iter().any(|line| line.text == "new"));
        let new_file = load_file(&comparison, 2).unwrap();
        assert_eq!(new_file.rows.len(), 1);
        assert_eq!(new_file.rows[0].kind, LineKind::Added);
        assert_eq!(new_file.rows[0].text, "new");
        assert_eq!(new_file.rows[0].new, Some(1));
        assert_eq!(r.run(&["diff", "--cached", "--name-only"]), "tracked.txt");
    }

    fn entry(r: &Repo, path: &str, staged: bool) -> ChangedFile {
        compare(&r.0, Target::Worktree)
            .unwrap()
            .files
            .into_iter()
            .find(|f| f.path == PathBuf::from(path) && f.staged == staged)
            .unwrap()
    }

    #[test]
    fn stage_and_unstage_preserve_worktree_and_unrelated_index_entries() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "base\n").unwrap();
        fs::write(r.0.join("other"), "base\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "partial\n").unwrap();
        fs::write(r.0.join("other"), "unrelated\n").unwrap();
        r.run(&["add", "file", "other"]);
        fs::write(r.0.join("file"), "working\n").unwrap();
        toggle_staging(&r.0, &entry(&r, "file", false)).unwrap();
        assert_eq!(r.run(&["show", ":file"]), "working");
        toggle_staging(&r.0, &entry(&r, "file", true)).unwrap();
        assert_eq!(r.run(&["show", ":file"]), "base");
        assert_eq!(fs::read_to_string(r.0.join("file")).unwrap(), "working\n");
        assert_eq!(r.run(&["show", ":other"]), "unrelated");
        fs::remove_file(r.0.join("file")).unwrap();
        toggle_staging(&r.0, &entry(&r, "file", false)).unwrap();
        assert_eq!(entry(&r, "file", true).status, "D");
        toggle_staging(&r.0, &entry(&r, "file", true)).unwrap();
        assert!(!r.0.join("file").exists());
        assert_eq!(r.run(&["show", ":file"]), "base");
    }

    #[test]
    fn stage_untracked_and_unstage_before_first_commit_with_literal_paths() {
        let r = Repo::new();
        let path = "-literal[*]: name\nfile";
        fs::write(r.0.join(path), "new\n").unwrap();
        fs::write(r.0.join("other"), "other\n").unwrap();
        toggle_staging(&r.0, &entry(&r, path, false)).unwrap();
        let c = compare(&r.0, Target::Worktree).unwrap();
        let index = c.files.iter().position(|f| f.staged).unwrap();
        assert!(
            load_file(&c, index)
                .unwrap()
                .rows
                .iter()
                .any(|l| l.text == "new" && l.kind == LineKind::Added)
        );
        toggle_staging(&r.0, &entry(&r, path, true)).unwrap();
        assert!(r.run(&["ls-files"]).is_empty());
        assert_eq!(fs::read_to_string(r.0.join(path)).unwrap(), "new\n");
        assert!(entry(&r, path, false).untracked);
    }

    #[test]
    fn unstage_rename_restores_both_index_paths_and_can_restage() {
        let r = Repo::new();
        fs::write(r.0.join("before"), "same\n").unwrap();
        r.commit("base");
        r.run(&["mv", "before", "after"]);
        let renamed = entry(&r, "after", true);
        assert!(renamed.status.starts_with('R'));
        toggle_staging(&r.0, &renamed).unwrap();
        assert_eq!(r.run(&["ls-files"]), "before");
        assert!(!r.0.join("before").exists());
        assert_eq!(fs::read_to_string(r.0.join("after")).unwrap(), "same\n");
        let mut unstaged_rename = renamed;
        unstaged_rename.staged = false;
        toggle_staging(&r.0, &unstaged_rename).unwrap();
        assert_eq!(r.run(&["ls-files"]), "after");
    }

    #[test]
    fn directory_batch_handles_nested_files_renames_and_preserves_other_entries() {
        let r = Repo::new();
        fs::create_dir_all(r.0.join("dir/nested")).unwrap();
        fs::write(r.0.join("dir/edit"), "base\n").unwrap();
        fs::write(r.0.join("dir/nested/delete"), "deleted\n").unwrap();
        fs::write(r.0.join("outside"), "base\n").unwrap();
        fs::write(r.0.join("rename-source"), "rename\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("dir/edit"), "edited\n").unwrap();
        fs::remove_file(r.0.join("dir/nested/delete")).unwrap();
        fs::write(r.0.join("dir/nested/new[*]"), "new\n").unwrap();
        fs::write(r.0.join("outside"), "staged outside\n").unwrap();
        r.run(&["add", "outside"]);
        let files: Vec<_> = compare(&r.0, Target::Worktree)
            .unwrap()
            .files
            .into_iter()
            .filter(|f| !f.staged && f.path.starts_with("dir"))
            .collect();
        assert_eq!(files.len(), 3);
        toggle_staging_files(&r.0, &files).unwrap();
        assert_eq!(r.run(&["show", ":dir/edit"]), "edited");
        assert_eq!(r.run(&["show", ":dir/nested/new[*]"]), "new");
        r.run(&["mv", "rename-source", "dir/renamed"]);
        let files: Vec<_> = compare(&r.0, Target::Worktree)
            .unwrap()
            .files
            .into_iter()
            .filter(|f| f.staged && f.path.starts_with("dir"))
            .collect();
        assert_eq!(files.len(), 4);
        toggle_staging_files(&r.0, &files).unwrap();
        assert_eq!(r.run(&["diff", "--cached", "--name-only"]), "outside");
        assert_eq!(
            fs::read_to_string(r.0.join("dir/edit")).unwrap(),
            "edited\n"
        );
        assert!(!r.0.join("dir/nested/delete").exists());
        assert!(r.0.join("dir/nested/new[*]").exists());
        assert!(r.0.join("dir/renamed").exists());
        assert!(!r.0.join("rename-source").exists());
    }

    /// Index content of `path`, byte for byte.
    fn index_text(r: &Repo, path: &str) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&r.0)
            .args(["show", &format!(":{path}")])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Stage (or unstage, for the staged entry) the `nth` change block.
    fn stage_block(r: &Repo, path: &str, staged: bool, nth: usize) -> Result<(), String> {
        let c = compare(&r.0, Target::Worktree).unwrap();
        let index = c
            .files
            .iter()
            .position(|f| f.path == Path::new(path) && f.staged == staged)
            .unwrap();
        let rows = load_file(&c, index).unwrap().rows;
        let block = crate::patch::change_blocks(&rows)[nth].clone();
        stage_change_block(&c, index, &rows, block)
    }

    fn numbered(count: usize, edit: &[(usize, &str)]) -> String {
        (1..=count)
            .map(|n| {
                let text = edit
                    .iter()
                    .find(|(line, _)| *line == n)
                    .map_or(n.to_string(), |(_, text)| text.to_string());
                text + "\n"
            })
            .collect()
    }

    #[test]
    fn stage_and_unstage_one_of_two_separated_hunks() {
        let r = Repo::new();
        let path = "dir/odd \"name\" ü.txt";
        fs::create_dir_all(r.0.join("dir")).unwrap();
        let base = numbered(12, &[]);
        let working = numbered(12, &[(2, "two"), (10, "ten")]);
        fs::write(r.0.join(path), &base).unwrap();
        r.commit("base");
        fs::write(r.0.join(path), &working).unwrap();
        stage_block(&r, path, false, 0).unwrap();
        assert_eq!(index_text(&r, path), numbered(12, &[(2, "two")]));
        assert_eq!(fs::read_to_string(r.0.join(path)).unwrap(), working);
        // The remaining unstaged block and the staged one are each alone now.
        stage_block(&r, path, true, 0).unwrap();
        assert_eq!(index_text(&r, path), base);
        stage_block(&r, path, false, 1).unwrap();
        assert_eq!(index_text(&r, path), numbered(12, &[(10, "ten")]));
        stage_block(&r, path, false, 0).unwrap();
        assert_eq!(index_text(&r, path), working);
        assert!(compare(&r.0, Target::Worktree).unwrap().files[0].staged);
        assert_eq!(fs::read_to_string(r.0.join(path)).unwrap(), working);
    }

    #[test]
    fn hunks_at_the_end_of_a_file_without_trailing_newline() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "a\nb\nc\nd\ne").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "A\nb\nc\nd\nE").unwrap();
        stage_block(&r, "file", false, 1).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\nE");
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\ne");
        // Adding the missing newline is a change block of its own.
        fs::write(r.0.join("file"), "a\nb\nc\nd\ne\n").unwrap();
        stage_block(&r, "file", false, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\ne\n");
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\ne");
    }

    #[test]
    fn hunk_of_additions_at_the_top_of_a_file() {
        let r = Repo::new();
        fs::write(r.0.join("file"), numbered(8, &[])).unwrap();
        r.commit("base");
        let working = format!("top\nsecond\n{}", numbered(8, &[(8, "eight")]));
        fs::write(r.0.join("file"), &working).unwrap();
        stage_block(&r, "file", false, 0).unwrap();
        assert_eq!(
            index_text(&r, "file"),
            format!("top\nsecond\n{}", numbered(8, &[]))
        );
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), numbered(8, &[]));
        assert_eq!(fs::read_to_string(r.0.join("file")).unwrap(), working);
    }

    #[test]
    fn adjacent_changes_form_one_block_and_stage_together() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "a\nb\nc\nd\ne\nf\ng\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "a\nB\nC\nnew\nd\nE\nf\ng\n").unwrap();
        stage_block(&r, "file", false, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nB\nC\nnew\nd\ne\nf\ng\n");
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\ne\nf\ng\n");
        // The block one context line further down stages alone.
        stage_block(&r, "file", false, 1).unwrap();
        assert_eq!(index_text(&r, "file"), "a\nb\nc\nd\nE\nf\ng\n");
    }

    #[test]
    fn hunks_of_a_partially_staged_file_apply_to_the_index() {
        let r = Repo::new();
        fs::write(r.0.join("file"), numbered(12, &[])).unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), numbered(12, &[(2, "two")])).unwrap();
        r.run(&["add", "file"]);
        let working = numbered(12, &[(2, "two"), (6, "six"), (11, "eleven")]);
        fs::write(r.0.join("file"), &working).unwrap();
        // Unstaged shows index → worktree: six and eleven.
        stage_block(&r, "file", false, 1).unwrap();
        assert_eq!(
            index_text(&r, "file"),
            numbered(12, &[(2, "two"), (11, "eleven")])
        );
        // Staged shows HEAD → index: two and eleven.
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), numbered(12, &[(11, "eleven")]));
        assert_eq!(fs::read_to_string(r.0.join("file")).unwrap(), working);
    }

    #[test]
    fn hunks_keep_crlf_line_endings() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "a\r\nb\r\nc\r\nd\r\ne\r\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "A\r\nb\r\nc\r\nd\r\nE\r\n").unwrap();
        stage_block(&r, "file", false, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "A\r\nb\r\nc\r\nd\r\ne\r\n");
        stage_block(&r, "file", true, 0).unwrap();
        assert_eq!(index_text(&r, "file"), "a\r\nb\r\nc\r\nd\r\ne\r\n");
    }

    #[test]
    fn unstage_a_hunk_of_a_staged_rename_keeps_the_rename() {
        let r = Repo::new();
        fs::write(r.0.join("before"), numbered(12, &[])).unwrap();
        r.commit("base");
        r.run(&["mv", "before", "after"]);
        fs::write(
            r.0.join("after"),
            numbered(12, &[(2, "two"), (11, "eleven")]),
        )
        .unwrap();
        r.run(&["add", "after"]);
        assert!(entry(&r, "after", true).status.starts_with('R'));
        stage_block(&r, "after", true, 0).unwrap();
        assert_eq!(r.run(&["ls-files"]), "after");
        assert_eq!(index_text(&r, "after"), numbered(12, &[(11, "eleven")]));
    }

    #[test]
    fn hunks_of_new_and_deleted_files_stage_the_whole_file() {
        let r = Repo::new();
        fs::write(r.0.join("gone"), "old\n").unwrap();
        r.commit("base");
        fs::remove_file(r.0.join("gone")).unwrap();
        fs::write(r.0.join("new"), "one\ntwo\n").unwrap();
        stage_block(&r, "new", false, 0).unwrap();
        assert_eq!(index_text(&r, "new"), "one\ntwo\n");
        stage_block(&r, "gone", false, 0).unwrap();
        assert_eq!(entry(&r, "gone", true).status, "D");
        stage_block(&r, "new", true, 0).unwrap();
        assert!(entry(&r, "new", false).untracked);
        assert_eq!(fs::read_to_string(r.0.join("new")).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn stale_or_whitespace_ignoring_views_are_refused() {
        let r = Repo::new();
        fs::write(r.0.join("file"), numbered(8, &[])).unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), numbered(8, &[(2, " 2"), (7, "seven")])).unwrap();
        let c = compare(&r.0, Target::Worktree).unwrap();
        let ignore = LoadOptions {
            ignore_whitespace: true,
        };
        let rows = load_file_with(&c, 0, ignore).unwrap().rows;
        let block = crate::patch::change_blocks(&rows)[0].clone();
        assert!(
            stage_change_block(&c, 0, &rows, block)
                .unwrap_err()
                .contains("changed")
        );
        let rows = load_file(&c, 0).unwrap().rows;
        fs::write(r.0.join("file"), numbered(8, &[(7, "seven")])).unwrap();
        let block = crate::patch::change_blocks(&rows)[0].clone();
        assert!(stage_change_block(&c, 0, &rows, block).is_err());
        assert_eq!(index_text(&r, "file"), numbered(8, &[]));
    }

    #[test]
    fn staging_failures_leave_index_untouched() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "base\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "changed\n").unwrap();
        let file = entry(&r, "file", false);
        fs::write(r.0.join(".git/index.lock"), "locked").unwrap();
        assert!(toggle_staging(&r.0, &file).is_err());
        assert_eq!(r.run(&["show", ":file"]), "base");
    }

    #[test]
    fn unresolved_conflicts_cannot_be_toggled() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "base\n").unwrap();
        r.commit("base");
        let main = r.run(&["symbolic-ref", "--short", "HEAD"]);
        r.run(&["checkout", "-qb", "side"]);
        fs::write(r.0.join("file"), "side\n").unwrap();
        r.commit("side");
        r.run(&["checkout", "-q", &main]);
        fs::write(r.0.join("file"), "main\n").unwrap();
        r.commit("main");
        let output = git(&r.0, &[arg("merge"), arg("side")]).unwrap();
        assert!(!output.status.success());
        let before = r.run(&["ls-files", "--unmerged"]);
        let file = entry(&r, "file", true);
        assert!(
            toggle_staging(&r.0, &file)
                .unwrap_err()
                .contains("conflicts")
        );
        assert_eq!(r.run(&["ls-files", "--unmerged"]), before);
        fs::write(r.0.join("clean"), "new\n").unwrap();
        let mut conflict = file;
        conflict.staged = false;
        assert!(toggle_staging_files(&r.0, &[entry(&r, "clean", false), conflict]).is_err());
        assert!(r.run(&["ls-files", "clean"]).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn untracked_symlinks_are_shown_without_following_them() {
        use std::os::unix::fs::symlink;
        let r = Repo::new();
        fs::write(r.0.join("tracked"), "base\n").unwrap();
        r.commit("initial");
        let outside = r.0.with_extension("outside");
        fs::write(&outside, "outside content\n").unwrap();
        symlink(&outside, r.0.join("link")).unwrap();

        let comparison = compare(&r.0, Target::Worktree).unwrap();
        let link_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from("link"))
            .unwrap();
        let diff = load_file(&comparison, link_index).unwrap();
        assert!(diff.rows.is_empty());
        assert!(diff.summary.unwrap().contains("symbolic link"));
        let _ = fs::remove_file(outside);
    }

    #[test]
    fn merge_commit_compares_against_first_parent() {
        let r = Repo::new();
        fs::write(r.0.join("base"), "base\n").unwrap();
        r.commit("base");
        let main_branch = r.run(&["symbolic-ref", "--short", "HEAD"]);
        r.run(&["branch", "side"]);
        fs::write(r.0.join("main"), "main\n").unwrap();
        let first_parent = r.commit("main change");
        r.run(&["checkout", "-q", "side"]);
        fs::write(r.0.join("side"), "side\n").unwrap();
        r.commit("side change");
        r.run(&["checkout", "-q", &main_branch]);
        r.run(&["merge", "-q", "--no-ff", "side", "-m", "merge"]);
        let merge = r.run(&["rev-parse", "HEAD"]);
        let history = commit_history(&r.0, "HEAD", 0, 100).unwrap();
        assert_eq!(history[0].id, merge);
        assert!(history.iter().any(|c| c.subject == "side change"));
        let comparison = compare(&r.0, Target::Commit(merge)).unwrap();
        assert_eq!(comparison.old, first_parent);
        assert!(
            comparison
                .files
                .iter()
                .any(|f| f.path == PathBuf::from("side"))
        );
    }

    #[test]
    fn handles_mode_change_pure_rename_binary_deletion_and_odd_paths() {
        let r = Repo::new();
        let odd = "colon:\tline\nbreak.txt";
        fs::write(r.0.join(odd), "old\n").unwrap();
        fs::write(r.0.join("binary"), [0u8, 1, 2, 255]).unwrap();
        fs::write(r.0.join("binary rename old"), [0u8, 1, 2, 255]).unwrap();
        fs::write(r.0.join("binary same old"), [0u8, 4, 5, 255]).unwrap();
        fs::write(r.0.join("rename old"), "complete file\nsecond line").unwrap();
        r.commit("initial");
        fs::rename(r.0.join("rename old"), r.0.join("rename new")).unwrap();
        fs::rename(r.0.join("binary rename old"), r.0.join("binary rename new")).unwrap();
        fs::write(r.0.join("binary rename new"), [0u8, 1, 3, 255]).unwrap();
        fs::rename(r.0.join("binary same old"), r.0.join("binary same new")).unwrap();
        fs::set_permissions(r.0.join(odd), {
            use std::os::unix::fs::PermissionsExt;
            fs::Permissions::from_mode(0o755)
        })
        .unwrap();
        fs::remove_file(r.0.join("binary")).unwrap();
        let commit = r.commit("mode rename delete");
        let comparison = compare(&r.0, Target::Commit(commit)).unwrap();
        let rename_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from("rename new"))
            .unwrap();
        let rename = load_file(&comparison, rename_index).unwrap();
        assert_eq!(rename.rows.len(), 3);
        assert_eq!(rename.rows[0].text, "complete file");
        assert_eq!(rename.rows[0].old, Some(1));
        assert_eq!(rename.rows[0].new, Some(1));
        assert_eq!(rename.rows[2].kind, LineKind::Note);
        let mode_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from(odd))
            .unwrap();
        let mode = load_file(&comparison, mode_index).unwrap();
        assert!(mode.summary.as_deref().unwrap().contains("mode"));
        assert!(!mode.rows.is_empty());
        let binary_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from("binary"))
            .unwrap();
        let binary = load_file(&comparison, binary_index).unwrap();
        assert!(binary.summary.as_deref().unwrap().contains("Binary files"));
        let binary_rename_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from("binary rename new"))
            .unwrap();
        let binary_rename = load_file(&comparison, binary_rename_index).unwrap();
        assert!(
            binary_rename
                .summary
                .as_deref()
                .unwrap()
                .contains("Binary files")
        );
        assert!(binary_rename.rows.is_empty());
        let binary_same_index = comparison
            .files
            .iter()
            .position(|f| f.path == PathBuf::from("binary same new"))
            .unwrap();
        let binary_same = load_file(&comparison, binary_same_index).unwrap();
        assert!(
            binary_same
                .summary
                .as_deref()
                .unwrap()
                .contains("Binary file contents")
        );
        assert!(binary_same.rows.is_empty());
    }

    #[test]
    fn parses_numstat_lines_binary_and_renames() {
        let stats =
            parse_numstat(b"3\t1\tsrc/a b.rs\0-\t-\timage.png\x002\t0\t\0old\tname\0new\tname\0")
                .unwrap();
        assert_eq!(
            stats[&PathBuf::from("src/a b.rs")],
            DiffStat::Lines {
                added: 3,
                removed: 1
            }
        );
        assert_eq!(stats[&PathBuf::from("image.png")], DiffStat::Binary);
        assert_eq!(
            stats[&PathBuf::from("new\tname")],
            DiffStat::Lines {
                added: 2,
                removed: 0
            }
        );
        assert!(!stats.contains_key(&PathBuf::from("old\tname")));
        assert!(parse_numstat(b"").unwrap().is_empty());
        assert!(parse_numstat(b"x\ty\tfile\0").is_err());
        assert!(parse_numstat(b"1\t1\t\0only-old\0").is_err());
    }

    #[test]
    fn worktree_files_carry_line_counts_per_section() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "one\ntwo\nthree\n").unwrap();
        fs::write(r.0.join("binary"), [0u8, 1, 2]).unwrap();
        fs::write(r.0.join("before"), "same\nlines\n").unwrap();
        r.commit("base");
        fs::write(r.0.join("file"), "one\n2\nthree\nfour\n").unwrap();
        r.run(&["add", "file"]);
        fs::write(r.0.join("file"), "one\nthree\nfour\n").unwrap();
        fs::write(r.0.join("binary"), [0u8, 9, 9, 9]).unwrap();
        r.run(&["mv", "before", "after"]);
        fs::write(r.0.join("untracked"), "a\nb\nno newline").unwrap();
        fs::write(r.0.join("untracked binary"), [0u8, 1]).unwrap();
        let stat = |path: &str, staged: bool| entry(&r, path, staged).stat;
        let lines = |added, removed| Some(DiffStat::Lines { added, removed });
        assert_eq!(stat("file", true), lines(2, 1));
        assert_eq!(stat("file", false), lines(0, 1));
        assert_eq!(stat("binary", false), Some(DiffStat::Binary));
        assert_eq!(stat("after", true), lines(0, 0));
        assert_eq!(stat("untracked", false), lines(3, 0));
        assert_eq!(stat("untracked binary", false), Some(DiffStat::Binary));
        let commit = r.commit("next");
        let c = compare(&r.0, Target::Commit(commit)).unwrap();
        let file = c.files.iter().find(|f| f.path == Path::new("file"));
        assert_eq!(file.unwrap().stat, lines(1, 1));
    }

    #[test]
    fn parses_hunks_and_no_newline_marker() {
        let diff =
            parse_patch("@@ -1,2 +1,2 @@\n keep\n-old\n+new\n\\ No newline at end of file\n")
                .unwrap();
        assert_eq!(diff.rows.len(), 4);
        assert_eq!(diff.rows[0].old, Some(1));
        assert_eq!(diff.rows[0].new, Some(1));
        assert_eq!(diff.rows[3].kind, LineKind::Note);
        assert_eq!(diff.rows[3].text, "\\ No newline at end of file");
    }

    #[test]
    fn preserves_carriage_return_in_patch_content() {
        let diff = parse_patch("@@ -1 +1 @@\n-old\r\n+new\r\n").unwrap();
        assert_eq!(diff.rows[0].text, "old\r");
        assert_eq!(diff.rows[1].text, "new\r");
    }

    #[test]
    fn summarizes_submodule_patch_without_treating_it_as_file_text() {
        let diff = parse_patch(
            "diff --git a/dependency b/dependency\nindex aaaaaaa..bbbbbbb 160000\n--- a/dependency\n+++ b/dependency\n@@ -1 +1 @@\n-Subproject commit aaaaaaa\n+Subproject commit bbbbbbb\n",
        )
        .unwrap();
        assert!(diff.rows.is_empty());
        assert!(diff.summary.unwrap().contains("Submodule change"));
    }

    #[test]
    fn rejects_out_of_range_file_index() {
        let c = Comparison {
            repo: PathBuf::new(),
            old: String::new(),
            new: String::new(),
            label: String::new(),
            working_tree: false,
            files: vec![],
        };
        assert!(load_file(&c, 0).unwrap_err().contains("out of range"));
    }

    #[test]
    fn reports_invalid_repository_and_revision() {
        let path = std::env::temp_dir().join(format!("not-a-git-repo-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        assert!(compare(&path, Target::Branch("main".into())).is_err());
        let repo = Repo::new();
        assert!(compare(&repo.0, Target::Commit("no-such-revision".into())).is_err());
    }

    #[test]
    fn file_patch_covers_staged_unstaged_untracked_and_commits() {
        let r = Repo::new();
        fs::write(r.0.join("file"), "one\ntwo\n").unwrap();
        let first = r.commit("first");
        fs::write(r.0.join("file"), "one\nstaged\n").unwrap();
        r.run(&["add", "file"]);
        fs::write(r.0.join("file"), "one\nworking\n").unwrap();
        fs::write(r.0.join("new file"), "fresh\n").unwrap();
        let c = compare(&r.0, Target::Worktree).unwrap();
        let patch = |path: &str, staged: bool| {
            let index = c
                .files
                .iter()
                .position(|f| f.path == Path::new(path) && f.staged == staged)
                .unwrap();
            file_patch(&c, index).unwrap()
        };
        let staged = patch("file", true);
        assert!(staged.contains("-two\n+staged\n"), "{staged}");
        let unstaged = patch("file", false);
        assert!(unstaged.contains("-staged\n+working\n"), "{unstaged}");
        let untracked = patch("new file", false);
        assert!(untracked.contains("+++ b/new file"), "{untracked}");
        assert!(untracked.contains("+fresh\n"), "{untracked}");
        r.run(&["add", "-A"]);
        r.run(&["commit", "-qm", "second"]);
        let c = compare(&r.0, Target::Commit("HEAD".into())).unwrap();
        assert_eq!(c.old, first);
        let committed = file_patch(&c, 0).unwrap();
        assert!(committed.contains("-two\n+working\n"), "{committed}");
    }
}
