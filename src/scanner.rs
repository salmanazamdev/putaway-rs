//! File metadata collection for watched inbox folders.
//!
//! The scanner only reads directory entries and metadata. It never moves,
//! renames, deletes, or opens file contents.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::config::Config;

/// A regular file found directly inside a watched folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    /// Full path to the file.
    pub path: PathBuf,
    /// Expanded watched folder that contained the file.
    pub source_folder: PathBuf,
    /// Original file name, including its extension.
    pub file_name: String,
    /// Original file stem, without the final extension.
    pub stem: String,
    /// Lowercase extension without a leading dot, when present.
    pub extension: Option<String>,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Last modification time reported by the filesystem.
    pub modified: Option<SystemTime>,
    /// Creation time reported by the filesystem, when available.
    pub created: Option<SystemTime>,
}

/// A directory entry the scanner deliberately did not classify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Path that was skipped.
    pub path: PathBuf,
    /// Why the entry was skipped.
    pub reason: SkipReason,
}

/// Why a directory entry was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Hidden or operating-system metadata file.
    HiddenOrSystem,
    /// Incomplete or temporary file extension from the configuration.
    IgnoredExtension,
    /// Directory entries are not scanned recursively in the dry-run engine.
    Directory,
    /// Symbolic links are not followed.
    Symlink,
    /// Entry is not a regular file.
    NotRegularFile,
}

/// A folder or entry that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    /// Path that could not be read.
    pub path: PathBuf,
    /// Human-readable operating-system error.
    pub message: String,
}

/// The deterministic result of scanning watched folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Regular files available for classification, sorted by path.
    pub files: Vec<ScannedFile>,
    /// Entries deliberately skipped, sorted by path.
    pub skipped: Vec<SkippedEntry>,
    /// Read errors that did not stop the rest of the scan.
    pub errors: Vec<ScanError>,
}

/// Scans the folders configured in `config.watch`.
///
/// Only entries directly inside each watched folder are considered. Nested
/// project folders are not treated as inboxes, which prevents Putaway from
/// repeatedly scanning files it has already organized.
#[must_use]
pub fn scan_configured_folders(config: &Config) -> ScanReport {
    scan_folders(&config.watch.folders, &config.watch.ignore_extensions)
}

/// Scans inbox folders and collects metadata for regular files.
///
/// Folder paths may use `~`, `%NAME%`, `$NAME`, or `${NAME}` environment
/// references. Unknown environment references are left unchanged and will
/// normally produce a read error for that folder.
#[must_use]
pub fn scan_folders(folders: &[PathBuf], ignore_extensions: &[String]) -> ScanReport {
    let ignored: BTreeSet<String> = ignore_extensions
        .iter()
        .map(|extension| extension.trim_start_matches('.').to_lowercase())
        .collect();
    let mut report = ScanReport::default();
    let mut seen_folders = BTreeSet::new();

    for folder in folders {
        let expanded = expand_path(folder);
        if !seen_folders.insert(expanded.clone()) {
            continue;
        }
        scan_folder(&expanded, &ignored, &mut report);
    }

    report
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    report
        .skipped
        .sort_by(|left, right| left.path.cmp(&right.path));
    report
        .errors
        .sort_by(|left, right| left.path.cmp(&right.path));
    report
}

fn scan_folder(folder: &Path, ignored: &BTreeSet<String>, report: &mut ScanReport) {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            report.errors.push(ScanError {
                path: folder.to_path_buf(),
                message: error.to_string(),
            });
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                report.errors.push(ScanError {
                    path: folder.to_path_buf(),
                    message: error.to_string(),
                });
                continue;
            }
        };
        scan_entry(folder, &entry, ignored, report);
    }
}

fn scan_entry(
    folder: &Path,
    entry: &fs::DirEntry,
    ignored: &BTreeSet<String>,
    report: &mut ScanReport,
) {
    let path = entry.path();
    let file_name = entry.file_name().to_string_lossy().into_owned();
    let file_type = match entry.file_type() {
        Ok(file_type) => file_type,
        Err(error) => {
            report.errors.push(ScanError {
                path,
                message: error.to_string(),
            });
            return;
        }
    };

    let skip_reason = if is_hidden_or_system(&file_name) {
        Some(SkipReason::HiddenOrSystem)
    } else if file_type.is_symlink() {
        Some(SkipReason::Symlink)
    } else if file_type.is_dir() {
        Some(SkipReason::Directory)
    } else if !file_type.is_file() {
        Some(SkipReason::NotRegularFile)
    } else if extension_of(&file_name).is_some_and(|extension| ignored.contains(&extension)) {
        Some(SkipReason::IgnoredExtension)
    } else {
        None
    };

    if let Some(reason) = skip_reason {
        report.skipped.push(SkippedEntry { path, reason });
        return;
    }

    let metadata = match entry.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            report.errors.push(ScanError {
                path,
                message: error.to_string(),
            });
            return;
        }
    };

    report.files.push(ScannedFile {
        path,
        source_folder: folder.to_path_buf(),
        stem: stem_of(&file_name),
        extension: extension_of(&file_name),
        file_name,
        size_bytes: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
    });
}

fn is_hidden_or_system(file_name: &str) -> bool {
    file_name.starts_with('.')
        || matches!(
            file_name.to_lowercase().as_str(),
            ".ds_store" | "desktop.ini" | "thumbs.db"
        )
}

fn extension_of(file_name: &str) -> Option<String> {
    Path::new(file_name)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
}

fn stem_of(file_name: &str) -> String {
    Path::new(file_name).file_stem().map_or_else(
        || file_name.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    )
}

/// Expands a leading `~` and environment references in a configured path.
///
/// Supported references are `%NAME%`, `$NAME`, and `${NAME}`. Unknown
/// references remain unchanged so validation and scan errors show the value
/// the user actually configured.
#[must_use]
pub fn expand_path(path: &Path) -> PathBuf {
    let home = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from);
    expand_path_with(path, home.as_deref(), |name| env::var(name).ok())
}

fn expand_path_with(
    path: &Path,
    home: Option<&Path>,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> PathBuf {
    let text = path.to_string_lossy();
    let expanded = expand_environment(&text, &lookup_env);

    if expanded == "~" {
        return home.map_or_else(|| PathBuf::from(expanded), Path::to_path_buf);
    }
    if let Some(rest) = expanded
        .strip_prefix("~/")
        .or_else(|| expanded.strip_prefix("~\\"))
    {
        if let Some(home) = home {
            return home.join(rest);
        }
    }

    PathBuf::from(expanded)
}

fn expand_environment(text: &str, lookup_env: &impl Fn(&str) -> Option<String>) -> String {
    let mut expanded = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();

    while let Some(character) = chars.next() {
        match character {
            '%' => {
                let name: String = chars.by_ref().take_while(|next| *next != '%').collect();
                if let Some(value) = lookup_env(&name) {
                    expanded.push_str(&value);
                } else {
                    expanded.push('%');
                    expanded.push_str(&name);
                    expanded.push('%');
                }
            }
            '$' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    let name: String = chars.by_ref().take_while(|next| *next != '}').collect();
                    if let Some(value) = lookup_env(&name) {
                        expanded.push_str(&value);
                    } else {
                        expanded.push_str("${");
                        expanded.push_str(&name);
                        expanded.push('}');
                    }
                } else {
                    let mut name = String::new();
                    while chars
                        .peek()
                        .is_some_and(|next| next.is_ascii_alphanumeric() || *next == '_')
                    {
                        name.push(chars.next().expect("peeked character exists"));
                    }
                    if name.is_empty() {
                        expanded.push('$');
                    } else if let Some(value) = lookup_env(&name) {
                        expanded.push_str(&value);
                    } else {
                        expanded.push('$');
                        expanded.push_str(&name);
                    }
                }
            }
            _ => expanded.push(character),
        }
    }

    expanded
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::expand_path_with;

    #[test]
    fn expands_home_and_environment_references() {
        let home = Path::new("/home/example");
        let lookup = |name: &str| match name {
            "USERPROFILE" => Some("/users/example".to_owned()),
            "PROJECTS" => Some("/work/projects".to_owned()),
            _ => None,
        };

        assert_eq!(
            expand_path_with(Path::new("~/Downloads"), Some(home), lookup),
            PathBuf::from("/home/example/Downloads")
        );
        assert_eq!(
            expand_path_with(Path::new("%USERPROFILE%/Downloads"), Some(home), lookup),
            PathBuf::from("/users/example/Downloads")
        );
        assert_eq!(
            expand_path_with(Path::new("${PROJECTS}/video"), Some(home), lookup),
            PathBuf::from("/work/projects/video")
        );
        assert_eq!(
            expand_path_with(Path::new("$MISSING/video"), Some(home), lookup),
            PathBuf::from("$MISSING/video")
        );
    }
}
