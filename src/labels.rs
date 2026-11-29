//! Plain-language descriptions of what a comparison shows.

use crate::git::{ChangedFile, Comparison, Target};

/// Hashes Git uses for the empty tree (SHA-1 and SHA-256 repositories).
const EMPTY_TREES: [&str; 2] = [
    "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
];

/// Extra revision details that are known from loaded history, if any.
#[derive(Clone, Copy, Debug, Default)]
pub struct RevisionInfo<'a> {
    /// Checked-out branch, or `None` for a detached `HEAD`.
    pub current_branch: Option<&'a str>,
    /// Commit id of `HEAD`, when known.
    pub head: Option<&'a str>,
    /// Subject of the selected commit, when known.
    pub subject: Option<&'a str>,
}

/// Abbreviate a commit id for display.
pub fn short_id(id: &str) -> &str {
    match id.char_indices().nth(7) {
        Some((byte, _)) => &id[..byte],
        None => id,
    }
}

fn branch_name(name: &str) -> &str {
    name.strip_prefix("refs/heads/").unwrap_or(name)
}

fn is_empty_tree(id: &str) -> bool {
    EMPTY_TREES.contains(&id)
}

fn at(name: &str, id: Option<&str>) -> String {
    match id {
        Some(id) => format!("{name} @ {}", short_id(id)),
        None => name.to_owned(),
    }
}

/// Describe a comparison, e.g. `HEAD (main @ a1b2c3d) → Working tree`.
pub fn comparison_line(target: &Target, c: &Comparison, info: RevisionInfo) -> String {
    if c.working_tree {
        let head = match (info.current_branch, info.head) {
            (Some(branch), head) => format!("HEAD ({})", at(branch, head)),
            (None, Some(head)) => format!("HEAD ({})", short_id(head)),
            (None, None) => "HEAD".to_owned(),
        };
        return format!("{head} → Working tree");
    }
    match target {
        Target::Branch(name) => {
            let old = at(info.current_branch.unwrap_or("HEAD"), Some(&c.old));
            format!("{old} → {}", at(branch_name(name), Some(&c.new)))
        }
        _ => {
            let new = short_id(&c.new);
            let old = if is_empty_tree(&c.old) {
                "Empty tree".to_owned()
            } else {
                format!("{new}^")
            };
            match info.subject {
                Some(subject) => format!("{old} → {new} \"{subject}\""),
                None => format!("{old} → {new}"),
            }
        }
    }
}

/// A short form of [`comparison_line`] without commit ids or subjects, for
/// narrow toolbars, e.g. `HEAD → Working tree` or `main → feature/x`.
pub fn comparison_line_short(target: &Target, c: &Comparison, info: RevisionInfo) -> String {
    if c.working_tree {
        return "HEAD → Working tree".to_owned();
    }
    match target {
        Target::Branch(name) => format!(
            "{} → {}",
            info.current_branch.unwrap_or("HEAD"),
            branch_name(name)
        ),
        _ => {
            let new = short_id(&c.new);
            if is_empty_tree(&c.old) {
                format!("Empty tree → {new}")
            } else {
                format!("{new}^ → {new}")
            }
        }
    }
}

/// Headings for the old and new columns of a side-by-side diff.
pub fn column_labels(target: &Target, c: &Comparison, file: &ChangedFile) -> (String, String) {
    if c.working_tree {
        return if file.staged {
            ("HEAD".into(), "Index".into())
        } else {
            ("Index".into(), "Working tree".into())
        };
    }
    match target {
        Target::Branch(name) => ("HEAD".into(), branch_name(name).into()),
        _ => {
            let new = short_id(&c.new);
            let old = if is_empty_tree(&c.old) {
                "Empty tree".into()
            } else {
                format!("{new}^")
            };
            (old, new.into())
        }
    }
}

/// A short status word for a changed file, if it is more than a modification.
pub fn status_chip(file: &ChangedFile) -> Option<String> {
    if file.untracked {
        return Some("Untracked".into());
    }
    match file.status.chars().next() {
        Some('A') => Some("Added".into()),
        Some('D') => Some("Deleted".into()),
        Some('R') => Some(format!("Renamed from {}", file.old_path.display())),
        Some('C') => Some(format!("Copied from {}", file.old_path.display())),
        Some('T') => Some("Type changed".into()),
        Some('U') => Some("Conflicted".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comparison(old: &str, new: &str, working_tree: bool) -> Comparison {
        Comparison {
            repo: "/repo".into(),
            old: old.into(),
            new: new.into(),
            label: String::new(),
            working_tree,
            files: Vec::new(),
        }
    }

    fn file(status: &str, staged: bool) -> ChangedFile {
        ChangedFile {
            path: "src/new.rs".into(),
            old_path: "src/old.rs".into(),
            status: status.into(),
            untracked: false,
            staged,
            stat: None,
        }
    }

    #[test]
    fn comparison_lines_describe_each_target() {
        let worktree = comparison("INDEX", "WORKTREE", true);
        let info = RevisionInfo {
            current_branch: Some("main"),
            head: Some("a1b2c3d4e5f6"),
            subject: None,
        };
        assert_eq!(
            comparison_line(&Target::Worktree, &worktree, info),
            "HEAD (main @ a1b2c3d) → Working tree"
        );
        assert_eq!(
            comparison_line(
                &Target::Worktree,
                &worktree,
                RevisionInfo {
                    current_branch: None,
                    head: Some("a1b2c3d4e5f6"),
                    subject: None
                }
            ),
            "HEAD (a1b2c3d) → Working tree"
        );
        assert_eq!(
            comparison_line(&Target::Worktree, &worktree, RevisionInfo::default()),
            "HEAD → Working tree"
        );

        let branch = comparison("a1b2c3d4e5f6", "9f8e7d6c5b4a", false);
        assert_eq!(
            comparison_line(&Target::Branch("feature/x".into()), &branch, info),
            "main @ a1b2c3d → feature/x @ 9f8e7d6"
        );
        assert_eq!(
            comparison_line(
                &Target::Branch("refs/heads/feature/x".into()),
                &branch,
                RevisionInfo::default()
            ),
            "HEAD @ a1b2c3d → feature/x @ 9f8e7d6"
        );

        let commit = comparison("0123456789", "a1b2c3d4e5f6", false);
        let target = Target::Commit("a1b2c3d4e5f6".into());
        assert_eq!(
            comparison_line(
                &target,
                &commit,
                RevisionInfo {
                    subject: Some("Fix bug"),
                    ..info
                }
            ),
            "a1b2c3d^ → a1b2c3d \"Fix bug\""
        );
        let root = comparison(EMPTY_TREES[0], "a1b2c3d4e5f6", false);
        assert_eq!(
            comparison_line(&target, &root, RevisionInfo::default()),
            "Empty tree → a1b2c3d"
        );
    }

    #[test]
    fn short_comparison_lines_drop_ids_and_subjects() {
        let info = RevisionInfo {
            current_branch: Some("main"),
            head: Some("a1b2c3d4e5f6"),
            subject: Some("Fix bug"),
        };
        let worktree = comparison("INDEX", "WORKTREE", true);
        assert_eq!(
            comparison_line_short(&Target::Worktree, &worktree, info),
            "HEAD → Working tree"
        );
        let branch = comparison("a1b2c3d4e5f6", "9f8e7d6c5b4a", false);
        assert_eq!(
            comparison_line_short(
                &Target::Branch("refs/heads/feature/x".into()),
                &branch,
                info
            ),
            "main → feature/x"
        );
        assert_eq!(
            comparison_line_short(
                &Target::Branch("feature/x".into()),
                &branch,
                RevisionInfo::default()
            ),
            "HEAD → feature/x"
        );
        let target = Target::Commit("a1b2c3d4e5f6".into());
        let commit = comparison("0123456789", "a1b2c3d4e5f6", false);
        assert_eq!(
            comparison_line_short(&target, &commit, info),
            "a1b2c3d^ → a1b2c3d"
        );
        let root = comparison(EMPTY_TREES[0], "a1b2c3d4e5f6", false);
        assert_eq!(
            comparison_line_short(&target, &root, info),
            "Empty tree → a1b2c3d"
        );
        for (target, c) in [
            (Target::Worktree, &worktree),
            (Target::Branch("feature/x".into()), &branch),
            (target.clone(), &commit),
        ] {
            assert!(
                comparison_line_short(&target, c, info).len()
                    <= comparison_line(&target, c, info).len()
            );
        }
    }

    #[test]
    fn column_labels_name_each_side() {
        let worktree = comparison("INDEX", "WORKTREE", true);
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            column_labels(&Target::Worktree, &worktree, &file("M", true)),
            pair("HEAD", "Index")
        );
        assert_eq!(
            column_labels(&Target::Worktree, &worktree, &file("M", false)),
            pair("Index", "Working tree")
        );
        let branch = comparison("a1b2c3d4e5f6", "9f8e7d6c5b4a", false);
        assert_eq!(
            column_labels(
                &Target::Branch("refs/heads/feature".into()),
                &branch,
                &file("M", false)
            ),
            pair("HEAD", "feature")
        );
        let commit = comparison("0123456789", "a1b2c3d4e5f6", false);
        let target = Target::Commit("a1b2c3d4e5f6".into());
        assert_eq!(
            column_labels(&target, &commit, &file("M", false)),
            pair("a1b2c3d^", "a1b2c3d")
        );
    }

    #[test]
    fn status_chips_only_describe_notable_changes() {
        assert_eq!(status_chip(&file("M", false)), None);
        assert_eq!(status_chip(&file("A", false)).as_deref(), Some("Added"));
        assert_eq!(status_chip(&file("D", true)).as_deref(), Some("Deleted"));
        assert_eq!(
            status_chip(&file("R100", true)).as_deref(),
            Some("Renamed from src/old.rs")
        );
        let mut untracked = file("A", false);
        untracked.untracked = true;
        assert_eq!(status_chip(&untracked).as_deref(), Some("Untracked"));
        assert_eq!(short_id("abc"), "abc");
    }
}
