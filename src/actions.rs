//! Opening files in external applications.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

/// Environment variable holding an editor command such as `code -g {file}:{line}`.
pub const EDITOR_VARIABLE: &str = "DIFFER_EDITOR";

/// Split a command template into words, honouring single and double quotes.
fn split_words(template: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote = None;
    for ch in template.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(ch);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(word);
    }
    words
}

/// Program and arguments that open `file` at `line`.
///
/// A non-empty `template` (from `DIFFER_EDITOR`) has `{file}` and `{line}`
/// replaced; the file is appended when it has no `{file}` placeholder.
/// Otherwise the platform's default opener is used.
pub fn editor_command(
    template: Option<&str>,
    file: &Path,
    line: usize,
) -> (OsString, Vec<OsString>) {
    let words = template.map(split_words).unwrap_or_default();
    if let Some((program, rest)) = words.split_first() {
        let file_text = file.to_string_lossy();
        let mut has_file = false;
        let mut args: Vec<OsString> = rest
            .iter()
            .map(|word| {
                if word == "{file}" {
                    has_file = true;
                    return file.as_os_str().to_owned();
                }
                has_file |= word.contains("{file}");
                word.replace("{file}", &file_text)
                    .replace("{line}", &line.to_string())
                    .into()
            })
            .collect();
        if !has_file {
            args.push(file.as_os_str().to_owned());
        }
        return (program.into(), args);
    }
    if cfg!(windows) {
        (
            "cmd".into(),
            vec![
                "/C".into(),
                "start".into(),
                "".into(),
                file.as_os_str().to_owned(),
            ],
        )
    } else if cfg!(target_os = "macos") {
        ("open".into(), vec![file.as_os_str().to_owned()])
    } else {
        ("xdg-open".into(), vec![file.as_os_str().to_owned()])
    }
}

/// Start a program without blocking. Launch failures are returned; a non-zero
/// exit status is reported later through `on_failure` from a helper thread.
pub fn spawn_detached(
    program: OsString,
    args: Vec<OsString>,
    on_failure: impl FnOnce(String) + Send + 'static,
) -> Result<(), String> {
    let name = program.to_string_lossy().into_owned();
    let mut child = Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not run {name}: {error}"))?;
    std::thread::spawn(move || match child.wait() {
        Ok(status) if !status.success() => on_failure(format!("{name} exited with {status}")),
        Err(error) => on_failure(format!("{name} failed: {error}")),
        _ => {}
    });
    Ok(())
}

/// Open `file` at `line` using `DIFFER_EDITOR` or the system default application.
pub fn open_in_editor(
    file: &Path,
    line: usize,
    on_failure: impl FnOnce(String) + Send + 'static,
) -> Result<(), String> {
    let template = std::env::var(EDITOR_VARIABLE).ok();
    let (program, args) = editor_command(template.as_deref(), file, line);
    spawn_detached(program, args, on_failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn editor_templates_fill_placeholders_or_append_the_file() {
        let file = Path::new("/repo/my file.rs");
        let (program, args) = editor_command(Some("code -g {file}:{line}"), file, 12);
        assert_eq!(program, "code");
        assert_eq!(strings(&args), ["-g", "/repo/my file.rs:12"]);
        let (program, args) = editor_command(Some("'/opt/My Editor/bin' --wait"), file, 3);
        assert_eq!(program, "/opt/My Editor/bin");
        assert_eq!(strings(&args), ["--wait", "/repo/my file.rs"]);
        let (_, args) = editor_command(Some("subl {file} +{line}"), file, 7);
        assert_eq!(strings(&args), ["/repo/my file.rs", "+7"]);
        let (program, args) = editor_command(Some("   "), file, 1);
        assert!(!program.is_empty());
        assert_eq!(args.last().unwrap(), file.as_os_str());
    }

    #[test]
    fn missing_programs_fail_to_spawn() {
        assert!(spawn_detached("differ-no-such-program".into(), vec![], |_| {}).is_err());
    }
}
