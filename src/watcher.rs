//! Polling watcher with stable-file detection.
//!
//! Polling is deliberately boring: it behaves the same on Windows, macOS,
//! and Linux, needs no platform notification dependency, and naturally
//! recovers from missed events. A file is processed only after its size and
//! modification time stay unchanged for the configured stability period.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::executor::{ApplyOptions, MoveOperation};
use crate::history::apply_plan_with_history;
use crate::planner::{Plan, PlanStatus, build_plan};
use crate::review::{ReviewItem, enqueue_plan};
use crate::scanner::{ScanError, ScanReport, ScannedFile, scan_configured_folders};

const APPLY_RETRY_DELAY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FileSignature {
    path: PathBuf,
    size_bytes: u64,
    modified_unix_seconds: Option<u64>,
    modified_subsec_nanos: Option<u32>,
}

#[derive(Debug, Clone)]
struct Observation {
    signature: FileSignature,
    unchanged_since: Instant,
}

/// Stateful polling watcher.
///
/// Keep one watcher alive across poll cycles so stability observations and
/// already-processed signatures are remembered.
#[derive(Debug, Default)]
pub struct Watcher {
    observations: BTreeMap<PathBuf, Observation>,
    processed: BTreeSet<FileSignature>,
    retry_after: BTreeMap<FileSignature, Instant>,
}

/// What happened during one watcher poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchCycleReport {
    /// Regular files seen in watched folders.
    pub scanned_files: usize,
    /// Files stable enough to classify in this cycle.
    pub stable_files: usize,
    /// Files still changing or waiting for the stability period.
    pub waiting_for_stability: usize,
    /// Ready files moved automatically in auto mode.
    pub applied: Vec<MoveOperation>,
    /// History batch for automatic moves, when any moved.
    pub batch_id: Option<String>,
    /// Newly queued review items.
    pub queued: Vec<ReviewItem>,
    /// Review items already present in the persistent queue.
    pub already_queued: usize,
    /// Stable files deliberately ignored or left alone.
    pub ignored_or_left: usize,
    /// Scanner errors from watched folders.
    pub scan_errors: Vec<ScanError>,
    /// Automatic apply failure, when ready files could not move.
    pub apply_error: Option<String>,
}

/// A watcher cycle failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchError {
    message: String,
}

impl WatchError {
    fn new(message: String) -> Self {
        Self { message }
    }
}

impl fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for WatchError {}

impl Watcher {
    /// Creates an empty watcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs one poll cycle.
    ///
    /// Ready items move only when the configuration mode is auto; the planner
    /// turns them into review items in review mode. Review items are added to
    /// the persistent queue and left in place.
    ///
    /// # Errors
    ///
    /// Returns [`WatchError`] when planning or queue persistence fails.
    /// Automatic apply failures are reported in the cycle report and retried
    /// after a delay, so one locked file does not kill the watcher.
    pub fn poll_once(
        &mut self,
        config: &Config,
        date: &str,
        history_path: &Path,
        review_path: &Path,
    ) -> Result<WatchCycleReport, WatchError> {
        let scan = scan_configured_folders(config);
        self.poll_scan(config, scan, date, history_path, review_path)
    }

    fn poll_scan(
        &mut self,
        config: &Config,
        scan: ScanReport,
        date: &str,
        history_path: &Path,
        review_path: &Path,
    ) -> Result<WatchCycleReport, WatchError> {
        let now = Instant::now();
        let present_paths: BTreeSet<PathBuf> =
            scan.files.iter().map(|file| file.path.clone()).collect();
        self.observations
            .retain(|path, _| present_paths.contains(path));
        self.processed
            .retain(|signature| present_paths.contains(&signature.path));
        self.retry_after
            .retain(|signature, _| present_paths.contains(&signature.path));

        let stable_for = Duration::from_secs(config.watch.stable_for_seconds);
        let mut stable_files = Vec::new();
        let mut waiting_for_stability = 0;

        for file in &scan.files {
            let signature = signature_for(file);
            if self.processed.contains(&signature) {
                continue;
            }
            if self
                .retry_after
                .get(&signature)
                .is_some_and(|retry_at| *retry_at > now)
            {
                waiting_for_stability += 1;
                continue;
            }

            let unchanged_since = match self.observations.get(&file.path) {
                Some(observation) if observation.signature == signature => {
                    observation.unchanged_since
                }
                _ => {
                    self.observations.insert(
                        file.path.clone(),
                        Observation {
                            signature: signature.clone(),
                            unchanged_since: now,
                        },
                    );
                    now
                }
            };

            if stable_for.is_zero() || now.duration_since(unchanged_since) >= stable_for {
                stable_files.push(file.clone());
            } else {
                waiting_for_stability += 1;
            }
        }

        let stable_scan = ScanReport {
            files: stable_files,
            skipped: scan.skipped.clone(),
            errors: scan.errors.clone(),
        };
        let plan = build_plan(config, &stable_scan, date)
            .map_err(|error| WatchError::new(error.to_string()))?;
        let enqueue = enqueue_plan(review_path, &plan, &stable_scan)
            .map_err(|error| WatchError::new(error.to_string()))?;

        let mut report = WatchCycleReport {
            scanned_files: scan.files.len(),
            stable_files: stable_scan.files.len(),
            waiting_for_stability,
            applied: Vec::new(),
            batch_id: None,
            queued: enqueue.added,
            already_queued: enqueue.already_queued,
            ignored_or_left: plan
                .items
                .iter()
                .filter(|item| matches!(item.status, PlanStatus::Ignore | PlanStatus::Leave))
                .count(),
            scan_errors: scan.errors,
            apply_error: None,
        };

        let has_ready = plan
            .items
            .iter()
            .any(|item| item.status == PlanStatus::Ready);
        if has_ready {
            match apply_plan_with_history(
                &plan,
                ApplyOptions {
                    include_review: false,
                },
                history_path,
            ) {
                Ok(result) => {
                    report.applied = result.report.operations;
                    report.batch_id = result.batch_id;
                    self.mark_processed(&plan, &stable_scan, true);
                }
                Err(error) => {
                    report.apply_error = Some(error.to_string());
                    self.mark_processed(&plan, &stable_scan, false);
                    for signature in ready_signatures(&plan, &stable_scan) {
                        self.retry_after.insert(signature, now + APPLY_RETRY_DELAY);
                    }
                }
            }
        } else {
            self.mark_processed(&plan, &stable_scan, true);
        }

        Ok(report)
    }

    fn mark_processed(&mut self, plan: &Plan, scan: &ScanReport, include_ready: bool) {
        let scanned: BTreeMap<&Path, &ScannedFile> = scan
            .files
            .iter()
            .map(|file| (file.path.as_path(), file))
            .collect();
        for item in &plan.items {
            if item.status == PlanStatus::Ready && !include_ready {
                continue;
            }
            if let Some(file) = scanned.get(item.source.as_path()) {
                let signature = signature_for(file);
                self.retry_after.remove(&signature);
                self.processed.insert(signature);
            }
        }
    }
}

fn ready_signatures(plan: &Plan, scan: &ScanReport) -> Vec<FileSignature> {
    let scanned: BTreeMap<&Path, &ScannedFile> = scan
        .files
        .iter()
        .map(|file| (file.path.as_path(), file))
        .collect();
    plan.items
        .iter()
        .filter(|item| item.status == PlanStatus::Ready)
        .filter_map(|item| scanned.get(item.source.as_path()))
        .map(|file| signature_for(file))
        .collect()
}

fn signature_for(file: &ScannedFile) -> FileSignature {
    let (modified_unix_seconds, modified_subsec_nanos) = modified_parts(file.modified);
    FileSignature {
        path: file.path.clone(),
        size_bytes: file.size_bytes,
        modified_unix_seconds,
        modified_subsec_nanos,
    }
}

fn modified_parts(modified: Option<SystemTime>) -> (Option<u64>, Option<u32>) {
    let Some(modified) = modified else {
        return (None, None);
    };
    match modified.duration_since(UNIX_EPOCH) {
        Ok(duration) => (Some(duration.as_secs()), Some(duration.subsec_nanos())),
        Err(_) => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::Watcher;
    use crate::config::{Category, CategoryAction, Config, Mode, Project, WatchConfig};
    use crate::review::load_queue;

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-watcher-{name}-{}-{unique}",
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

    fn category(id: &str, folder: &str, extension: &str, action: CategoryAction) -> Category {
        Category {
            id: id.to_owned(),
            folder: PathBuf::from(folder),
            priority: 100,
            extensions: vec![extension.to_owned()],
            keywords: Vec::new(),
            source_folder_contains: Vec::new(),
            exact_width: None,
            exact_height: None,
            require_keyword: false,
            action,
        }
    }

    fn config(root: &Path, mode: Mode, stable_for_seconds: u64) -> Config {
        Config {
            mode,
            active_project: Some("project".to_owned()),
            watch: WatchConfig {
                folders: vec![root.join("inbox")],
                stable_for_seconds,
                ..WatchConfig::default()
            },
            projects: vec![Project {
                id: "project".to_owned(),
                name: "Project".to_owned(),
                slug: None,
                root: root.join("project"),
                keywords: Vec::new(),
                folders: BTreeMap::new(),
            }],
            categories: vec![
                category("image", "assets", "jpg", CategoryAction::Organize),
                category("installer", "review", "exe", CategoryAction::Review),
            ],
            ..Config::default()
        }
    }

    #[test]
    fn auto_mode_moves_ready_and_queues_review() {
        let root = TestFolder::new("auto");
        fs::create_dir_all(root.0.join("inbox")).expect("inbox should exist");
        fs::write(root.0.join("inbox/photo.jpg"), b"photo").expect("photo should exist");
        fs::write(root.0.join("inbox/setup.exe"), b"installer").expect("installer should exist");
        let config = config(&root.0, Mode::Auto, 0);
        let history = root.0.join("history.jsonl");
        let review = root.0.join("review.json");
        let mut watcher = Watcher::new();

        let report = watcher
            .poll_once(&config, "2026-12-21", &history, &review)
            .expect("poll should work");

        assert_eq!(report.applied.len(), 1);
        assert_eq!(report.queued.len(), 1);
        assert!(!root.0.join("inbox/photo.jpg").exists());
        assert!(root.0.join("inbox/setup.exe").exists());
        assert_eq!(
            load_queue(&review)
                .expect("queue should load")
                .pending()
                .len(),
            1
        );

        let second = watcher
            .poll_once(&config, "2026-12-21", &history, &review)
            .expect("second poll should work");
        assert_eq!(second.applied.len(), 0);
        assert_eq!(second.queued.len(), 0);
    }

    #[test]
    fn review_mode_queues_confident_file_without_moving() {
        let root = TestFolder::new("review-mode");
        fs::create_dir_all(root.0.join("inbox")).expect("inbox should exist");
        fs::write(root.0.join("inbox/photo.jpg"), b"photo").expect("photo should exist");
        let config = config(&root.0, Mode::Review, 0);
        let mut watcher = Watcher::new();

        let report = watcher
            .poll_once(
                &config,
                "2026-12-21",
                &root.0.join("history.jsonl"),
                &root.0.join("review.json"),
            )
            .expect("poll should work");

        assert_eq!(report.applied.len(), 0);
        assert_eq!(report.queued.len(), 1);
        assert!(root.0.join("inbox/photo.jpg").exists());
    }

    #[test]
    fn unstable_file_waits_for_stability_period() {
        let root = TestFolder::new("stable");
        fs::create_dir_all(root.0.join("inbox")).expect("inbox should exist");
        fs::write(root.0.join("inbox/photo.jpg"), b"photo").expect("photo should exist");
        let config = config(&root.0, Mode::Auto, 60);
        let mut watcher = Watcher::new();

        let first = watcher
            .poll_once(
                &config,
                "2026-12-21",
                &root.0.join("history.jsonl"),
                &root.0.join("review.json"),
            )
            .expect("first poll should work");
        let second = watcher
            .poll_once(
                &config,
                "2026-12-21",
                &root.0.join("history.jsonl"),
                &root.0.join("review.json"),
            )
            .expect("second poll should work");

        assert_eq!(first.waiting_for_stability, 1);
        assert_eq!(second.waiting_for_stability, 1);
        assert!(root.0.join("inbox/photo.jpg").exists());
    }
}
