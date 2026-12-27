use differ::projects;
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const SIDEBAR_MIN: f32 = 140.0;
pub const SIDEBAR_MAX: f32 = 600.0;

/// Colour theme choice. `System` follows the operating system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// Whether the light palette applies, given the OS preference if known.
    pub fn is_light(self, system_light: Option<bool>) -> bool {
        match self {
            Self::System => system_light.unwrap_or(false),
            Self::Light => true,
            Self::Dark => false,
        }
    }
}

/// The style of the whole interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// Every changed file is a plant that blooms once it is staged.
    #[default]
    Garden,
    /// Neutral greys and nothing else.
    Plain,
}

impl Look {
    fn name(self) -> &'static str {
        match self {
            Self::Garden => "garden",
            Self::Plain => "plain",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "garden" => Some(Self::Garden),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub split: bool,
    pub full: bool,
    pub theme: Theme,
    pub look: Look,
    /// Keep the garden low, to show more code.
    pub low_garden: bool,
    pub code_zoom: f32,
    pub sidebar_width: f32,
    pub ignore_whitespace: bool,
    pub wrap: bool,
    pub last_repo: Option<PathBuf>,
    /// Show changed files as a flat list of full paths instead of a folder tree.
    pub flat_list: bool,
    /// Successfully opened projects, most recent first.
    pub recent_repos: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            split: false,
            full: false,
            theme: Theme::System,
            look: Look::default(),
            low_garden: false,
            code_zoom: 1.0,
            sidebar_width: 272.0,
            ignore_whitespace: false,
            wrap: false,
            last_repo: None,
            flat_list: false,
            recent_repos: Vec::new(),
        }
    }
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub fn config_path() -> Option<PathBuf> {
    let directory = if cfg!(windows) {
        absolute_env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        absolute_env("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        absolute_env("XDG_CONFIG_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".config")))
    }?;
    Some(directory.join("differ").join("settings"))
}

impl Settings {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(data) => Ok(Self::decode(&data)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn decode(data: &[u8]) -> Self {
        let mut settings = Self::default();
        // The native path occupies the bytes after the blank line, so paths
        // containing newlines or, on Unix, non-UTF-8 bytes do not need escaping.
        let Some(separator) = data.windows(2).position(|pair| pair == b"\n\n") else {
            return settings;
        };
        let Ok(header) = std::str::from_utf8(&data[..separator]) else {
            return settings;
        };
        let mut lines = header.lines();
        if lines.next() != Some("differ-settings-v1") {
            return settings;
        }
        let mut explicit_theme = false;
        for (key, value) in lines.filter_map(|line| line.split_once('=')) {
            match key {
                "split" => settings.split = value.parse().unwrap_or(settings.split),
                "full" => settings.full = value.parse().unwrap_or(settings.full),
                // Files written before the theme setting only stored `light`.
                "light" if !explicit_theme => {
                    if let Ok(light) = value.parse::<bool>() {
                        settings.theme = if light { Theme::Light } else { Theme::Dark };
                    }
                }
                "theme" => {
                    if let Some(theme) = Theme::parse(value) {
                        settings.theme = theme;
                        explicit_theme = true;
                    }
                }
                "look" => settings.look = Look::parse(value).unwrap_or(settings.look),
                "low_garden" => settings.low_garden = value.parse().unwrap_or(settings.low_garden),
                "zoom" => settings.code_zoom = bounded(value, settings.code_zoom, 0.5, 2.0),
                "flat_list" => settings.flat_list = value.parse().unwrap_or(settings.flat_list),
                "sidebar_width" => {
                    settings.sidebar_width =
                        bounded(value, settings.sidebar_width, SIDEBAR_MIN, SIDEBAR_MAX)
                }
                "ignore_whitespace" => {
                    settings.ignore_whitespace = value.parse().unwrap_or(settings.ignore_whitespace)
                }
                "wrap" => settings.wrap = value.parse().unwrap_or(settings.wrap),
                _ => {}
            }
        }
        // Version 1 stored a single path; newer files append NUL-separated
        // recent projects after it (paths cannot contain NUL).
        let mut paths = data[separator + 2..].split(|byte| *byte == 0);
        settings.last_repo = paths.next().and_then(path_from_bytes);
        let recent: Vec<PathBuf> = paths.filter_map(path_from_bytes).collect();
        settings.recent_repos = if data[separator + 2..].contains(&0) {
            projects::clean_recent(recent, projects::RECENT_LIMIT)
        } else {
            settings.last_repo.iter().cloned().collect()
        };
        settings
    }

    /// Record a successfully opened project as the default and most recent one.
    pub fn remember_project(&mut self, repo: &Path) {
        self.last_repo = Some(repo.to_path_buf());
        projects::push_recent(&mut self.recent_repos, repo, projects::RECENT_LIMIT);
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let result = (|| {
            write!(
                output,
                "differ-settings-v1\nsplit={}\nfull={}\ntheme={}\nlight={}\nlook={}\nlow_garden={}\nzoom={}\nsidebar_width={}\nflat_list={}\nignore_whitespace={}\nwrap={}\n\n",
                self.split,
                self.full,
                self.theme.name(),
                self.theme == Theme::Light,
                self.look.name(),
                self.low_garden,
                self.code_zoom,
                self.sidebar_width,
                self.flat_list,
                self.ignore_whitespace,
                self.wrap
            )?;
            if let Some(repo) = &self.last_repo {
                output.write_all(&path_bytes(repo))?;
            }
            for repo in &self.recent_repos {
                output.write_all(b"\0")?;
                output.write_all(&path_bytes(repo))?;
            }
            if self.recent_repos.is_empty() {
                output.write_all(b"\0")?;
            }
            output.flush()?;
            drop(output);
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

fn path_from_bytes(bytes: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    };
    #[cfg(not(unix))]
    let path = std::str::from_utf8(bytes).ok().map(PathBuf::from);
    path.filter(|path| path.is_absolute())
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    path.to_string_lossy().as_bytes().to_vec()
}

fn bounded(value: &str, default: f32, min: f32, max: f32) -> f32 {
    value
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .map_or(default, |value| value.clamp(min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_replace_the_previous_version() {
        let directory =
            env::temp_dir().join(format!("differ-settings-test-{}", std::process::id()));
        let file = directory.join("settings");
        let mut settings = Settings {
            split: true,
            full: true,
            theme: Theme::Light,
            look: Look::Plain,
            low_garden: true,
            code_zoom: 1.3,
            sidebar_width: 300.0,
            ignore_whitespace: true,
            wrap: true,
            last_repo: Some(directory.join("project with spaces")),
            flat_list: true,
            recent_repos: vec![
                directory.join("project with spaces"),
                directory.join("line\nbreak"),
            ],
        };
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap(), settings);
        settings.recent_repos.clear();
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap(), settings);
        settings.last_repo = None;
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap(), settings);
        for theme in [Theme::System, Theme::Dark] {
            settings.theme = theme;
            settings.save(&file).unwrap();
            assert_eq!(Settings::load(&file).unwrap(), settings);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invalid_values_keep_safe_defaults_or_are_clamped() {
        let settings = Settings::decode(
            b"differ-settings-v1\nsplit=true\nlight=garbage\nzoom=NaN\nsidebar_width=10\n\nrelative",
        );
        assert!(settings.split);
        assert_eq!(settings.theme, Theme::System);
        assert_eq!(settings.code_zoom, 1.0);
        assert_eq!(settings.sidebar_width, SIDEBAR_MIN);
        assert_eq!(settings.last_repo, None);
        assert!(!settings.flat_list);
        assert_eq!(Settings::decode(b"truncated"), Settings::default());
        // Files written before the flat-list option keep the tree layout.
        let old = Settings::decode(b"differ-settings-v1\nsplit=true\nsidebar_width=300\n\n/repo");
        assert!(!old.flat_list);
        assert_eq!(old.sidebar_width, 300.0);
        assert!(Settings::decode(b"differ-settings-v1\nflat_list=true\n\n").flat_list);
    }

    #[test]
    fn legacy_light_setting_maps_to_an_explicit_theme() {
        let decode = |text: &str| Settings::decode(text.as_bytes()).theme;
        assert_eq!(decode("differ-settings-v1\nlight=true\n\n"), Theme::Light);
        assert_eq!(decode("differ-settings-v1\nlight=false\n\n"), Theme::Dark);
        assert_eq!(decode("differ-settings-v1\nsplit=true\n\n"), Theme::System);
        // The newer key wins regardless of order; unknown values are ignored.
        assert_eq!(
            decode("differ-settings-v1\ntheme=system\nlight=true\n\n"),
            Theme::System
        );
        assert_eq!(
            decode("differ-settings-v1\nlight=true\ntheme=dark\n\n"),
            Theme::Dark
        );
        assert_eq!(
            decode("differ-settings-v1\nlight=true\ntheme=sepia\n\n"),
            Theme::Light
        );
        assert!(!Theme::System.is_light(None));
        assert!(Theme::System.is_light(Some(true)));
        assert!(!Theme::Dark.is_light(Some(true)));
    }

    #[test]
    fn version_one_last_project_becomes_the_first_recent_project() {
        let settings = Settings::decode(b"differ-settings-v1\nsplit=true\n\n/home/me/repo");
        assert_eq!(settings.last_repo, Some(PathBuf::from("/home/me/repo")));
        assert_eq!(settings.recent_repos, vec![PathBuf::from("/home/me/repo")]);
        let settings = Settings::decode(b"differ-settings-v1\n\n/a\0/b\0relative\0/a\0/c");
        assert_eq!(settings.last_repo, Some(PathBuf::from("/a")));
        assert_eq!(
            settings.recent_repos,
            ["/b", "/a", "/c"].map(PathBuf::from).to_vec()
        );
        assert!(
            Settings::decode(b"differ-settings-v1\n\n")
                .recent_repos
                .is_empty()
        );
    }

    #[test]
    fn remembering_a_project_updates_last_and_recent() {
        let mut settings = Settings::default();
        settings.remember_project(Path::new("/one"));
        settings.remember_project(Path::new("/two"));
        settings.remember_project(Path::new("/one"));
        assert_eq!(settings.last_repo, Some(PathBuf::from("/one")));
        assert_eq!(
            settings.recent_repos,
            ["/one", "/two"].map(PathBuf::from).to_vec()
        );
    }

    #[test]
    fn older_settings_files_default_the_newer_view_options() {
        let settings = Settings::decode(
            b"differ-settings-v1\nsplit=true\nfull=false\nlight=true\nzoom=1.2\nsidebar_width=250\n\n/repo",
        );
        assert!(settings.split && settings.theme == Theme::Light);
        assert!(!settings.ignore_whitespace);
        assert!(!settings.wrap);
        let settings =
            Settings::decode(b"differ-settings-v1\nwrap=true\nignore_whitespace=nope\n\n");
        assert!(settings.wrap);
        assert!(!settings.ignore_whitespace);
    }
}
