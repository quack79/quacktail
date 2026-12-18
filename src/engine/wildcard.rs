// SPDX-License-Identifier: GPL-3.0-only
//! Wildcard monitor path resolution (C# `FindFileUsingPattern` / `MonitorDirectoryWatcher`).
//!
//! A wildcard monitor path has a directory and a file name pattern containing
//! `*` and/or `?` (for example `C:\logs\service-*.log`). Resolution scans that
//! directory non-recursively and returns the matching regular file with the
//! newest modification time. Matching is case-insensitive on every platform,
//! matching the Windows behaviour of the C# version.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Whether `path`'s file name contains `*` or `?` wildcard characters.
pub fn has_wildcard(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(['*', '?']))
}

/// Case-insensitive wildcard match of one file name against a pattern.
/// `*` matches any sequence of characters and `?` matches one character.
pub fn matches_filename(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let (mut p, mut n) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_name = 0usize;

    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            star_name = n;
        } else if let Some(star_pos) = star {
            p = star_pos + 1;
            star_name += 1;
            n = star_name;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Parsed wildcard monitor path: one directory and one file name pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WildcardPath {
    pattern: PathBuf,
    directory: PathBuf,
    filename: String,
}

impl WildcardPath {
    /// Parses `path` into directory + file name pattern.
    pub fn new(path: &Path) -> Result<Self, String> {
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{} has no file name pattern", path.display()))?
            .to_owned();
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        Ok(Self {
            pattern: path.to_path_buf(),
            directory,
            filename,
        })
    }

    /// The original wildcard path.
    pub fn pattern(&self) -> &Path {
        &self.pattern
    }

    /// Directory scanned for matching files.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// File name pattern (may contain `*` and `?`).
    pub fn filename_pattern(&self) -> &str {
        &self.filename
    }

    /// Whether `path` (one entry in the directory) matches the pattern.
    pub fn matches_path(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| matches_filename(&self.filename, name))
    }

    /// Returns the newest matching regular file in the directory (non-recursive)
    /// by modification time. Missing directory or no match returns `Ok(None)`
    /// so callers can show a waiting state instead of an error.
    pub fn newest_match(&self) -> Result<Option<PathBuf>, String> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(format!(
                    "cannot read directory {}: {err}",
                    self.directory.display()
                ))
            }
        };

        let mut newest: Option<(SystemTime, String, PathBuf)> = None;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !matches_filename(&self.filename, name) {
                continue;
            }
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let replace = match &newest {
                None => true,
                Some((best_time, best_name, _)) => {
                    modified > *best_time || (modified == *best_time && name > best_name.as_str())
                }
            };
            if replace {
                newest = Some((modified, name.to_owned(), path));
            }
        }
        Ok(newest.map(|(_, _, path)| path))
    }
}

/// Resolves a wildcard path to its newest matching file.
pub fn newest_match(path: &Path) -> Result<Option<PathBuf>, String> {
    WildcardPath::new(path)?.newest_match()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quacktail-wildcard-{}-{}-{id}",
                tag,
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_with_time(path: &Path, content: &str, seconds: u64) {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .expect("create test file");
        file.write_all(content.as_bytes()).expect("write");
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .expect("set modified time");
    }

    #[test]
    fn has_wildcard_checks_file_name() {
        assert!(has_wildcard(Path::new("/logs/*.log")));
        assert!(has_wildcard(Path::new("service-?.log")));
        assert!(!has_wildcard(Path::new("/logs/app.log")));
        assert!(!has_wildcard(Path::new("/logs/star_dir/app.log")));
    }

    #[test]
    fn matches_filename_glob_cases() {
        assert!(matches_filename("*.log", "app.log"));
        assert!(matches_filename("*.log", "APP.LOG"));
        assert!(matches_filename("*.log", ".log"));
        assert!(!matches_filename("*.log", "app.txt"));
        assert!(matches_filename("app-?.log", "app-1.log"));
        assert!(!matches_filename("app-?.log", "app-12.log"));
        assert!(matches_filename("a*b*c", "aXXbYYc"));
        assert!(!matches_filename("a*b*c", "aXXbYY"));
        assert!(matches_filename("*", "anything"));
        assert!(matches_filename("literal.txt", "Literal.TXT"));
        assert!(!matches_filename("literal.txt", "literal.txt.bak"));
    }

    #[test]
    fn newest_match_picks_newest_matching_file_non_recursively() {
        let dir = TempDir::new("newest");
        write_with_time(&dir.file("old.log"), "old\n", 100);
        write_with_time(&dir.file("new.log"), "new\n", 200);
        write_with_time(&dir.file("other.txt"), "txt\n", 300);
        fs::create_dir_all(dir.file("sub")).unwrap();
        write_with_time(&dir.file("sub").join("nested.log"), "nested\n", 400);

        let pattern = dir.file("*.log");
        let wildcard = WildcardPath::new(&pattern).unwrap();
        assert_eq!(wildcard.directory(), dir.path.as_path());
        assert_eq!(wildcard.filename_pattern(), "*.log");
        assert_eq!(wildcard.newest_match().unwrap(), Some(dir.file("new.log")));

        // A single-character wildcard matches case-insensitively.
        write_with_time(&dir.file("A1.LOG"), "upper\n", 150);
        let single = dir.file("a?.log");
        assert_eq!(newest_match(&single).unwrap(), Some(dir.file("A1.LOG")));
    }

    #[test]
    fn newest_match_returns_none_for_no_match_or_missing_dir() {
        let dir = TempDir::new("nomatch");
        write_with_time(&dir.file("app.txt"), "txt\n", 100);
        assert_eq!(newest_match(&dir.file("*.log")).unwrap(), None);
        assert_eq!(
            newest_match(&dir.file("missing-dir").join("*.log")).unwrap(),
            None
        );
    }
}
