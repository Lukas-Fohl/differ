use crate::git::Target;
use std::{ffi::OsString, path::PathBuf};

pub const HELP: &str = "differ — desktop Git diff viewer

USAGE:
    differ [OPTIONS]

OPTIONS:
    --repo PATH       Git repository to open (default: last project or current directory)
    --branch REF      Compare checked-out HEAD with a local branch tip
    --commit REF      Compare a commit with its first parent
    -h, --help        Print this help

DEFAULT VIEW:
    With no --branch or --commit, show staged and unstaged changes plus
    untracked, non-ignored files in the current checkout.

REVISION DETAILS:
    --branch accepts a local branch name or a full ref such as
    refs/remotes/origin/feature. Comparing the checked-out branch with itself
    shows no changes.

    --commit accepts a SHA or Git revision such as HEAD~2. Root commits are
    compared with an empty tree; merge commits are compared with their first
    parent. --branch and --commit cannot be used together.

EXAMPLES:
    differ
    differ --repo /path/to/repo
    differ --branch feature/my-change
    differ --repo /path/to/repo --branch refs/remotes/origin/feature
    differ --commit HEAD
    differ --commit abc123

Double-click a working-tree file or folder to stage or unstage it. The viewer
does not check out branches, commit, or discard working-tree content.";

pub struct Options {
    pub repo: Option<PathBuf>,
    pub target: Target,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut repo = None;
    let mut target = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--repo") => repo = Some(args.next().ok_or("--repo requires a path")?.into()),
            Some(flag @ ("--branch" | "--commit")) => {
                if target.is_some() {
                    return Err("Choose exactly one of --branch and --commit".into());
                }
                let value = args
                    .next()
                    .ok_or_else(|| format!("{flag} requires a revision"))?
                    .into_string()
                    .map_err(|_| "Revision must be valid UTF-8")?;
                if value.is_empty() || value.starts_with('-') {
                    return Err("Revision must be nonempty and must not begin with '-'".into());
                }
                target = Some(if flag == "--branch" {
                    Target::Branch(value)
                } else {
                    Target::Commit(value)
                });
            }
            _ => return Err(format!("Unknown argument: {}", arg.to_string_lossy())),
        }
    }
    Ok(Some(Options {
        repo,
        target: target.unwrap_or(Target::Worktree),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(a: &[&str]) -> Result<Option<Options>, String> {
        parse(a.iter().map(OsString::from))
    }
    #[test]
    fn cli_contract() {
        assert!(matches!(
            args(&[]).unwrap().unwrap().target,
            Target::Worktree
        ));
        assert!(args(&["--help"]).unwrap().is_none());
        assert!(args(&["--branch", "main", "--commit", "HEAD"]).is_err());
        assert!(args(&["--commit"]).is_err());
        assert!(args(&["--branch", "--help"]).is_err());
        assert!(args(&["--unknown"]).is_err());
        let o = args(&["--repo", "/tmp/a b", "--commit", "HEAD~2"])
            .unwrap()
            .unwrap();
        assert_eq!(o.repo, Some(PathBuf::from("/tmp/a b")));
        assert_eq!(
            args(&["--repo", "."]).unwrap().unwrap().repo,
            Some(".".into())
        );
        assert!(args(&[]).unwrap().unwrap().repo.is_none());
        assert!(matches!(o.target, Target::Commit(s) if s == "HEAD~2"));
    }
}
