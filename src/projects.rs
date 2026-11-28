//! Pure helpers for recent projects, dropped folders, and commit timestamps.

use std::path::{Path, PathBuf};

/// Maximum number of remembered projects.
pub const RECENT_LIMIT: usize = 10;

/// Move `path` to the front of a most-recently-used list, removing duplicates
/// and keeping at most `limit` entries.
pub fn push_recent(list: &mut Vec<PathBuf>, path: &Path, limit: usize) {
    list.retain(|entry| entry != path);
    list.insert(0, path.to_path_buf());
    list.truncate(limit);
}

/// Dedupe a loaded list while keeping first occurrences, absolute paths only.
pub fn clean_recent(list: Vec<PathBuf>, limit: usize) -> Vec<PathBuf> {
    let mut clean: Vec<PathBuf> = Vec::new();
    for path in list {
        if path.is_absolute() && !clean.contains(&path) && clean.len() < limit {
            clean.push(path);
        }
    }
    clean
}

/// A dropped file opens the folder that contains it.
pub fn folder_for_drop(path: &Path, is_dir: bool) -> PathBuf {
    if is_dir {
        path.to_path_buf()
    } else {
        path.parent()
            .map_or_else(|| path.to_path_buf(), Path::to_path_buf)
    }
}

/// Display a path with the home directory abbreviated to `~`.
pub fn shorten_home(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() && home != Path::new("/") => {
            if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
            }
        }
        _ => path.display().to_string(),
    }
}

/// Compact relative time such as `just now`, `5m ago`, `3h ago`, `2d ago`,
/// `3w ago`, `4mo ago` or `2y ago`. Times in the future read as `just now`.
pub fn relative_time(now: i64, time: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const WEEK: i64 = 7 * DAY;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;
    let elapsed = now.saturating_sub(time);
    let (value, unit) = if elapsed < MINUTE {
        return "just now".into();
    } else if elapsed < HOUR {
        (elapsed / MINUTE, "m")
    } else if elapsed < DAY {
        (elapsed / HOUR, "h")
    } else if elapsed < WEEK {
        (elapsed / DAY, "d")
    } else if elapsed < MONTH {
        (elapsed / WEEK, "w")
    } else if elapsed < YEAR {
        (elapsed / MONTH, "mo")
    } else {
        (elapsed / YEAR, "y")
    };
    format!("{value}{unit} ago")
}

/// Current Unix time in seconds.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_time_uses_compact_units() {
        let now = 1_000_000_000;
        assert_eq!(relative_time(now, now), "just now");
        assert_eq!(relative_time(now, now - 59), "just now");
        assert_eq!(relative_time(now, now + 500), "just now");
        assert_eq!(relative_time(now, now - 5 * 60), "5m ago");
        assert_eq!(relative_time(now, now - 3 * 3600 - 10), "3h ago");
        assert_eq!(relative_time(now, now - 2 * 86400), "2d ago");
        assert_eq!(relative_time(now, now - 6 * 86400), "6d ago");
        assert_eq!(relative_time(now, now - 21 * 86400), "3w ago");
        assert_eq!(relative_time(now, now - 125 * 86400), "4mo ago");
        assert_eq!(relative_time(now, now - 800 * 86400), "2y ago");
        assert_eq!(
            relative_time(i64::MAX, i64::MIN),
            format!("{}y ago", i64::MAX / (365 * 86400))
        );
    }

    #[test]
    fn recent_list_is_deduped_most_recent_first_and_bounded() {
        let mut list = Vec::new();
        for i in 0..12 {
            push_recent(&mut list, Path::new(&format!("/p{i}")), RECENT_LIMIT);
        }
        assert_eq!(list.len(), RECENT_LIMIT);
        assert_eq!(list[0], Path::new("/p11"));
        assert_eq!(list[9], Path::new("/p2"));
        push_recent(&mut list, Path::new("/p5"), RECENT_LIMIT);
        assert_eq!(list[0], Path::new("/p5"));
        assert_eq!(list[1], Path::new("/p11"));
        assert_eq!(list.iter().filter(|p| *p == Path::new("/p5")).count(), 1);
        assert_eq!(list.len(), RECENT_LIMIT);
        let cleaned = clean_recent(
            vec!["/a".into(), "relative".into(), "/b".into(), "/a".into()],
            RECENT_LIMIT,
        );
        assert_eq!(cleaned, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    }

    #[test]
    fn dropped_files_open_their_folder_and_home_is_abbreviated() {
        assert_eq!(
            folder_for_drop(Path::new("/repo/src/main.rs"), false),
            Path::new("/repo/src")
        );
        assert_eq!(
            folder_for_drop(Path::new("/repo"), true),
            Path::new("/repo")
        );
        let home = Path::new("/home/me");
        assert_eq!(shorten_home(Path::new("/home/me"), home), "~");
        assert_eq!(
            shorten_home(Path::new("/home/me/code/x"), home),
            format!("~{}code/x", std::path::MAIN_SEPARATOR)
        );
        assert_eq!(shorten_home(Path::new("/opt/x"), home), "/opt/x");
        assert_eq!(shorten_home(Path::new("/opt/x"), Path::new("/")), "/opt/x");
    }
}
