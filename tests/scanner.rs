//! Integration tests for watched-folder scanning.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use putaway::scanner::{SkipReason, scan_folders};

struct TestFolder(PathBuf);

impl TestFolder {
    fn new(name: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time should be after the Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "putaway-scanner-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("test folder should be created");
        Self(path)
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn scans_regular_files_and_reports_skips() {
    let folder = TestFolder::new("regular");
    fs::write(folder.0.join("FotMob Ratings.JPG"), b"image").expect("image should be written");
    fs::write(folder.0.join("voiceover.mp3"), b"audio").expect("audio should be written");
    fs::write(folder.0.join("download.part"), b"partial").expect("partial should be written");
    fs::write(folder.0.join(".hidden"), b"hidden").expect("hidden file should be written");
    fs::create_dir(folder.0.join("nested")).expect("nested folder should be created");
    fs::write(folder.0.join("nested/ignored.png"), b"nested")
        .expect("nested file should be written");

    let report = scan_folders(
        std::slice::from_ref(&folder.0),
        &["part".to_owned(), "crdownload".to_owned()],
    );

    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.files.len(), 2);
    assert_eq!(report.files[0].file_name, "FotMob Ratings.JPG");
    assert_eq!(report.files[0].stem, "FotMob Ratings");
    assert_eq!(report.files[0].extension.as_deref(), Some("jpg"));
    assert_eq!(report.files[0].size_bytes, 5);
    assert_eq!(report.files[1].file_name, "voiceover.mp3");
    assert!(
        report
            .skipped
            .iter()
            .any(|entry| entry.reason == SkipReason::IgnoredExtension)
    );
    assert!(
        report
            .skipped
            .iter()
            .any(|entry| entry.reason == SkipReason::HiddenOrSystem)
    );
    assert!(
        report
            .skipped
            .iter()
            .any(|entry| entry.reason == SkipReason::Directory)
    );
}

#[test]
fn missing_folder_is_reported_without_stopping_other_folders() {
    let folder = TestFolder::new("missing");
    fs::write(folder.0.join("notes.txt"), b"notes").expect("notes should be written");
    let missing = folder.0.join("does-not-exist");

    let report = scan_folders(&[missing.clone(), folder.0.clone()], &[]);

    assert_eq!(report.files.len(), 1);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].path, missing);
}

#[test]
fn duplicate_watch_folders_are_scanned_once() {
    let folder = TestFolder::new("duplicate");
    fs::write(folder.0.join("notes.txt"), b"notes").expect("notes should be written");

    let report = scan_folders(&[folder.0.clone(), folder.0.clone()], &[]);

    assert_eq!(report.files.len(), 1);
    assert_eq!(report.errors.len(), 0);
}
