// SPDX-License-Identifier: GPL-3.0-only
//! Command-line parsing: file paths, `.qtsession` files, wildcard patterns,
//! `--help` and `--version`.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::config::SessionConfig;
use crate::ui::UiState;

/// File extension (case-insensitive) identifying saved sessions.
pub const SESSION_EXTENSION: &str = "qtsession";

/// One positional argument after option parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchArg {
    File(PathBuf),
    Session(PathBuf),
    Wildcard(PathBuf),
}

/// Result of parsing the command line (program name already removed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Run(Vec<LaunchArg>),
}

impl LaunchArg {
    pub fn path(&self) -> &PathBuf {
        match self {
            LaunchArg::File(path) | LaunchArg::Session(path) | LaunchArg::Wildcard(path) => path,
        }
    }
}

/// Parses arguments without the program name. `--help`/`-h` and
/// `--version`/`-V` win over positional arguments; blank arguments are
/// ignored; `.qtsession` paths are sessions and paths whose file name contains
/// `*` or `?` are wildcard monitors.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Command {
    let mut positional = Vec::new();
    let mut saw_version = false;
    for arg in args {
        let Some(text) = arg.to_str() else {
            // Non-UTF-8 path: cannot be an option or a wildcard pattern.
            if !arg.is_empty() {
                positional.push(LaunchArg::File(PathBuf::from(arg)));
            }
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed {
            "--help" | "-h" => return Command::Help,
            "--version" | "-V" => saw_version = true,
            _ => positional.push(classify_path(trimmed)),
        }
    }
    if saw_version {
        Command::Version
    } else {
        Command::Run(positional)
    }
}

fn classify_path(text: &str) -> LaunchArg {
    classify_pathbuf(PathBuf::from(text))
}

fn classify_pathbuf(path: PathBuf) -> LaunchArg {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(SESSION_EXTENSION))
    {
        LaunchArg::Session(path)
    } else if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains('*') || name.contains('?'))
    {
        LaunchArg::Wildcard(path)
    } else {
        LaunchArg::File(path)
    }
}

/// Classifies a path received from another launch (e.g. single-instance
/// forwarding) using the same rules as command-line arguments.
pub fn launch_arg_from_path(path: PathBuf) -> LaunchArg {
    classify_pathbuf(path)
}

/// Opens each parsed launch argument in order: log files and wildcard
/// patterns as tabs and `.qtsession` files as sessions.
pub fn open_launch_args(state: &mut UiState, args: impl IntoIterator<Item = LaunchArg>) {
    for arg in args {
        match arg {
            LaunchArg::File(path) | LaunchArg::Wildcard(path) => {
                state.open_files(std::iter::once(path));
            }
            LaunchArg::Session(path) => load_session(state, &path),
        }
    }
}

fn load_session(state: &mut UiState, session_path: &Path) {
    let text = match std::fs::read_to_string(session_path) {
        Ok(text) => text,
        Err(error) => {
            let message = format!("Could not open session {}: {error}", session_path.display());
            crate::platform::logging::error(&message);
            state.open_error = Some(message);
            return;
        }
    };
    let session: SessionConfig = match serde_json::from_str(&text) {
        Ok(session) => session,
        Err(error) => {
            let message = format!(
                "Could not parse session {}: {error}",
                session_path.display()
            );
            crate::platform::logging::error(&message);
            state.open_error = Some(message);
            return;
        }
    };
    let base = session_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut view_tabs = Vec::with_capacity(session.views.len());
    let mut failures = Vec::new();
    for view in &session.views {
        let path = if view.path.is_absolute() {
            view.path.clone()
        } else {
            base.join(&view.path)
        };
        let before = state.tabs.len();
        state.open_path(path.clone());
        let existing = state.tabs.iter().position(|tab| tab.path == path);
        let index = existing.or_else(|| (state.tabs.len() > before).then(|| state.tabs.len() - 1));
        match index {
            Some(index) => view_tabs.push(Some(index)),
            None => {
                if let Some(error) = &state.open_error {
                    failures.push(error.clone());
                }
                view_tabs.push(None);
            }
        }
    }
    let selected = view_tabs
        .get(session.selected_tab)
        .copied()
        .flatten()
        .or_else(|| view_tabs.iter().find_map(|index| *index));
    if let Some(index) = selected {
        state.active = Some(index);
    }
    if !failures.is_empty() {
        let message = format!(
            "Session {}: {}",
            session_path.display(),
            failures.join("; ")
        );
        crate::platform::logging::error(&message);
        state.open_error = Some(message);
    }
}

/// Multi-line `--help` text (version included).
pub fn help_text() -> String {
    format!(
        "QuackTail {version} - Windows Tail Utility to Monitor Trace Log Files\n\
         \n\
         Usage: QuackTail [OPTIONS] [FILES|SESSIONS]...\n\
         \n\
         Arguments:\n\
         \x20 FILES      Log files to open (.gz supported); paths with * or ? open a wildcard monitor\n\
         \x20 SESSIONS   .{SESSION_EXTENSION} files to load\n\
         \n\
         Options:\n\
         \x20 -h, --help       Print help\n\
         \x20 -V, --version    Print version\n",
        version = crate::platform::VERSION,
    )
}

/// Single-line `--version` text.
pub fn version_text() -> String {
    format!("QuackTail {}", crate::platform::VERSION)
}

/// Writes command output where a console user can see it. On Windows the
/// release binary is a GUI-subsystem executable: an inherited redirected
/// stdout (file or pipe) is used first, and only when there is no usable
/// output handle does it attach to the parent console and write `CONOUT$`.
pub fn write_console_output(text: &str) {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::mem::ManuallyDrop;
        use std::os::windows::io::{FromRawHandle, RawHandle};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN};
        use windows_sys::Win32::System::Console::{
            AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
        };

        // Prefer the stdout handle the parent handed us: if stdout was
        // redirected to a file or pipe, writing to CONOUT$ would bypass it.
        let stdout_handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if stdout_handle != INVALID_HANDLE_VALUE && !stdout_handle.is_null() {
            let file_type = unsafe { GetFileType(stdout_handle) };
            if file_type != FILE_TYPE_UNKNOWN {
                // ManuallyDrop keeps the inherited handle open after writing.
                let mut stdout = ManuallyDrop::new(unsafe {
                    std::fs::File::from_raw_handle(stdout_handle as RawHandle)
                });
                if stdout.write_all(text.as_bytes()).is_ok() && stdout.flush().is_ok() {
                    return;
                }
            }
        }

        // No usable inherited stdout: associate with the parent console.
        // SAFETY: AttachConsole only associates this process with its parent
        // console; no pointers or lifetimes are involved. Failure is harmless.
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        if let Ok(mut conout) = OpenOptions::new().write(true).open("CONOUT$") {
            if conout.write_all(text.as_bytes()).is_ok() && conout.flush().is_ok() {
                return;
            }
        }
    }
    let _ = std::io::stdout().write_all(text.as_bytes());
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_files_wildcards_and_sessions_in_order() {
        let parsed = parse_args(args(&[
            " logs/app.log ",
            r"C:\logs\*.log",
            "saved/run.QTSESSION",
            "",
        ]));
        assert_eq!(
            parsed,
            Command::Run(vec![
                LaunchArg::File(PathBuf::from("logs/app.log")),
                LaunchArg::Wildcard(PathBuf::from(r"C:\logs\*.log")),
                LaunchArg::Session(PathBuf::from("saved/run.QTSESSION")),
            ])
        );
    }

    #[test]
    fn question_mark_pattern_is_wildcard() {
        assert_eq!(
            parse_args(args(&["logs/app?.log"])),
            Command::Run(vec![LaunchArg::Wildcard(PathBuf::from("logs/app?.log"))])
        );
    }

    #[test]
    fn help_and_version_flags() {
        assert_eq!(parse_args(args(&["--help"])), Command::Help);
        assert_eq!(parse_args(args(&["-h", "file.log"])), Command::Help);
        assert_eq!(parse_args(args(&["--version"])), Command::Version);
        assert_eq!(parse_args(args(&["-V"])), Command::Version);
        assert_eq!(parse_args(args(&[])), Command::Run(Vec::new()));
    }

    #[test]
    fn help_and_version_texts() {
        let help = help_text();
        assert!(help.contains("Usage: QuackTail"));
        assert!(help.contains("--help"));
        assert!(help.contains("--version"));
        assert_eq!(
            version_text(),
            format!("QuackTail {}", crate::platform::VERSION)
        );
    }

    #[test]
    fn launch_arg_from_path_classifies_like_parse() {
        assert_eq!(
            launch_arg_from_path(PathBuf::from("logs/a.log")),
            LaunchArg::File(PathBuf::from("logs/a.log"))
        );
        assert_eq!(
            launch_arg_from_path(PathBuf::from("logs/*.log")),
            LaunchArg::Wildcard(PathBuf::from("logs/*.log"))
        );
        assert_eq!(
            launch_arg_from_path(PathBuf::from("s.QTSESSION")),
            LaunchArg::Session(PathBuf::from("s.QTSESSION"))
        );
    }
}
