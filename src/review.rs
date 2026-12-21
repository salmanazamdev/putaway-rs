//! Persistent review queue for uncertain files.
//!
//! Queued files stay exactly where they are. Approval re-checks the source
//! size and modification time before using the normal history-recording
//! executor, so a changed file cannot silently inherit an old decision.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::executor::MoveOperation;
use crate::history::apply_operations_with_history;
use crate::planner::{Plan, PlanStatus};
use crate::scanner::{ScanReport, ScannedFile};
use crate::state::default_app_data_file;

/// Current review-queue format version.
pub const REVIEW_VERSION: u32 = 1;

/// Lifecycle state of a queued review item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    /// Waiting for a human decision.
    Pending,
    /// Approved and moved through history.
    Approved,
    /// Rejected by the user; the file was left alone.
    Rejected,
    /// Source disappeared or changed after queueing.
    Stale,
}

/// One uncertain file waiting for, or recording, a human decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewItem {
    /// Stable queue identifier used by the CLI.
    pub id: String,
    /// Current source path when queued.
    pub source: PathBuf,
    /// Proposed destination, when the planner could choose one.
    pub destination: Option<PathBuf>,
    /// Suggested project identifier.
    pub project_id: Option<String>,
    /// Suggested category identifier.
    pub category_id: Option<String>,
    /// Classifier confidence from 0 to 100.
    pub confidence: u8,
    /// Human-readable decision reasons.
    pub reasons: Vec<String>,
    /// Source size when queued.
    pub size_bytes: u64,
    /// Source modification time in Unix seconds, when available.
    pub modified_unix_seconds: Option<u64>,
    /// Nanosecond part of the source modification time.
    pub modified_subsec_nanos: Option<u32>,
    /// Unix timestamp in seconds when queued.
    pub queued_at_unix_seconds: u64,
    /// Current queue status.
    pub status: ReviewStatus,
}

/// The complete persistent review queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewQueue {
    /// Queue format version.
    pub version: u32,
    /// Queued items in the order they were added.
    pub items: Vec<ReviewItem>,
}

impl Default for ReviewQueue {
    fn default() -> Self {
        Self {
            version: REVIEW_VERSION,
            items: Vec::new(),
        }
    }
}

impl ReviewQueue {
    /// Returns pending items in queue order.
    #[must_use]
    pub fn pending(&self) -> Vec<&ReviewItem> {
        self.items
            .iter()
            .filter(|item| item.status == ReviewStatus::Pending)
            .collect()
    }
}

/// Result of adding review items from a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueReport {
    /// Newly queued items.
    pub added: Vec<ReviewItem>,
    /// Review items already represented by the same source signature.
    pub already_queued: usize,
}

/// Result of approving one queued item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveReport {
    /// Approved queue item after its status update.
    pub item: ReviewItem,
    /// History batch that recorded the move.
    pub batch_id: Option<String>,
}

/// A review-queue read, write, or decision failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewError {
    message: String,
}

impl ReviewError {
    fn new(message: String) -> Self {
        Self { message }
    }
}

impl fmt::Display for ReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for ReviewError {}

/// Returns the platform-appropriate default review-queue path.
#[must_use]
pub fn default_review_path() -> PathBuf {
    default_app_data_file("review-queue.json", ".putaway-review-queue.json")
}

/// Loads the review queue. A missing file means an empty queue.
///
/// # Errors
///
/// Returns [`ReviewError`] when the file cannot be read, is malformed, or
/// uses an unsupported version.
pub fn load_queue(path: &Path) -> Result<ReviewQueue, ReviewError> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReviewQueue::default());
        }
        Err(error) => {
            return Err(ReviewError::new(format!(
                "could not read review queue {}: {error}",
                path.display()
            )));
        }
    };

    let queue: ReviewQueue = serde_json::from_str(&contents).map_err(|error| {
        ReviewError::new(format!("invalid review queue {}: {error}", path.display()))
    })?;
    if queue.version != REVIEW_VERSION {
        return Err(ReviewError::new(format!(
            "unsupported review queue version {} in {}",
            queue.version,
            path.display()
        )));
    }
    Ok(queue)
}

/// Saves the review queue by writing a temporary file and renaming it.
///
/// # Errors
///
/// Returns [`ReviewError`] when the queue folder or file cannot be written.
pub fn save_queue(path: &Path, queue: &ReviewQueue) -> Result<(), ReviewError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                ReviewError::new(format!(
                    "could not create review queue folder {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }

    let contents = serde_json::to_string_pretty(queue)
        .map_err(|error| ReviewError::new(format!("could not serialize review queue: {error}")))?;
    let temporary = temporary_path(path);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(contents.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(ReviewError::new(format!(
            "could not write review queue {}: {error}",
            path.display()
        )));
    }

    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        ReviewError::new(format!(
            "could not replace review queue {}: {error}",
            path.display()
        ))
    })
}

/// Adds every review-status plan item that is not already queued.
///
/// Identity is source path plus size and modification time. A rejected file
/// therefore does not return after a watcher restart unless it changes.
///
/// # Errors
///
/// Returns [`ReviewError`] when the queue cannot be loaded or saved.
pub fn enqueue_plan(
    queue_path: &Path,
    plan: &Plan,
    scan: &ScanReport,
) -> Result<EnqueueReport, ReviewError> {
    let mut queue = load_queue(queue_path)?;
    let scanned: BTreeMap<&Path, &ScannedFile> = scan
        .files
        .iter()
        .map(|file| (file.path.as_path(), file))
        .collect();
    let mut added = Vec::new();
    let mut already_queued = 0;

    for plan_item in plan
        .items
        .iter()
        .filter(|item| item.status == PlanStatus::Review)
    {
        let Some(file) = scanned.get(plan_item.source.as_path()) else {
            continue;
        };
        let (modified_unix_seconds, modified_subsec_nanos) = modified_parts(file.modified);
        let duplicate = queue.items.iter().any(|item| {
            item.source == plan_item.source
                && item.size_bytes == file.size_bytes
                && item.modified_unix_seconds == modified_unix_seconds
                && item.modified_subsec_nanos == modified_subsec_nanos
        });
        if duplicate {
            already_queued += 1;
            continue;
        }

        let item = ReviewItem {
            id: new_review_id(&queue),
            source: plan_item.source.clone(),
            destination: plan_item.destination.clone(),
            project_id: plan_item.project_id.clone(),
            category_id: plan_item.category_id.clone(),
            confidence: plan_item.confidence,
            reasons: plan_item.reasons.clone(),
            size_bytes: file.size_bytes,
            modified_unix_seconds,
            modified_subsec_nanos,
            queued_at_unix_seconds: unix_seconds(),
            status: ReviewStatus::Pending,
        };
        queue.items.push(item.clone());
        added.push(item);
    }

    if !added.is_empty() {
        save_queue(queue_path, &queue)?;
    }
    Ok(EnqueueReport {
        added,
        already_queued,
    })
}

/// Marks pending items stale when their source disappeared or changed.
///
/// # Errors
///
/// Returns [`ReviewError`] when the queue cannot be loaded or saved.
pub fn refresh_queue(queue_path: &Path) -> Result<ReviewQueue, ReviewError> {
    let mut queue = load_queue(queue_path)?;
    let mut changed = false;
    for item in &mut queue.items {
        if item.status == ReviewStatus::Pending && !source_matches(item) {
            item.status = ReviewStatus::Stale;
            changed = true;
        }
    }
    if changed {
        save_queue(queue_path, &queue)?;
    }
    Ok(queue)
}

/// Approves one pending item and moves it through recorded history.
///
/// # Errors
///
/// Returns [`ReviewError`] when the item is missing, not pending, has no
/// destination, changed since queueing, cannot be moved safely, or the queue
/// cannot be updated.
pub fn approve_item(
    queue_path: &Path,
    item_id: &str,
    history_path: &Path,
) -> Result<ApproveReport, ReviewError> {
    let mut queue = load_queue(queue_path)?;
    let index = queue
        .items
        .iter()
        .position(|item| item.id == item_id)
        .ok_or_else(|| ReviewError::new(format!("review item not found: {item_id}")))?;

    if queue.items[index].status != ReviewStatus::Pending {
        return Err(ReviewError::new(format!(
            "review item {item_id} is not pending"
        )));
    }
    let Some(destination) = queue.items[index].destination.clone() else {
        return Err(ReviewError::new(format!(
            "review item {item_id} has no proposed destination and cannot be approved; reject it or organize it manually"
        )));
    };
    if !source_matches(&queue.items[index]) {
        queue.items[index].status = ReviewStatus::Stale;
        save_queue(queue_path, &queue)?;
        return Err(ReviewError::new(format!(
            "review item {item_id} changed or disappeared after queueing; it was marked stale and nothing moved"
        )));
    }

    let operation = MoveOperation {
        source: queue.items[index].source.clone(),
        destination,
    };
    let result = apply_operations_with_history(vec![operation], 0, history_path)
        .map_err(|error| ReviewError::new(error.to_string()))?;

    queue.items[index].status = ReviewStatus::Approved;
    let item = queue.items[index].clone();
    save_queue(queue_path, &queue).map_err(|error| {
        ReviewError::new(format!(
            "file moved and history batch {:?} was recorded, but the review queue could not be updated: {error}",
            result.batch_id
        ))
    })?;

    Ok(ApproveReport {
        item,
        batch_id: result.batch_id,
    })
}

/// Rejects one pending item without touching its file.
///
/// # Errors
///
/// Returns [`ReviewError`] when the item is missing, not pending, or the
/// queue cannot be saved.
pub fn reject_item(queue_path: &Path, item_id: &str) -> Result<ReviewItem, ReviewError> {
    let mut queue = load_queue(queue_path)?;
    let item = queue
        .items
        .iter_mut()
        .find(|item| item.id == item_id)
        .ok_or_else(|| ReviewError::new(format!("review item not found: {item_id}")))?;
    if item.status != ReviewStatus::Pending {
        return Err(ReviewError::new(format!(
            "review item {item_id} is not pending"
        )));
    }
    item.status = ReviewStatus::Rejected;
    let rejected = item.clone();
    save_queue(queue_path, &queue)?;
    Ok(rejected)
}

fn source_matches(item: &ReviewItem) -> bool {
    let Ok(metadata) = fs::symlink_metadata(&item.source) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() != item.size_bytes
    {
        return false;
    }
    let (seconds, nanos) = modified_parts(metadata.modified().ok());
    seconds == item.modified_unix_seconds && nanos == item.modified_subsec_nanos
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

fn new_review_id(queue: &ReviewQueue) -> String {
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let id = format!("r{nanos}-{}-{}", std::process::id(), queue.items.len() + 1);
        if queue.items.iter().all(|item| item.id != id) {
            return id;
        }
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn temporary_path(path: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let file_name = path.file_name().map_or_else(
        || "review-queue.json".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!(".{file_name}.tmp-{}-{nanos}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{ReviewStatus, approve_item, enqueue_plan, load_queue, refresh_queue, reject_item};
    use crate::history::{BatchStatus, load_batches};
    use crate::planner::{Plan, PlanItem, PlanStatus};
    use crate::scanner::{ScanReport, ScannedFile};

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-review-{name}-{}-{unique}",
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

    fn plan_and_scan(source: PathBuf, destination: PathBuf) -> (Plan, ScanReport) {
        let metadata = fs::metadata(&source).expect("source metadata should exist");
        (
            Plan {
                items: vec![PlanItem {
                    source: source.clone(),
                    destination: Some(destination),
                    project_id: Some("project".to_owned()),
                    category_id: Some("installer".to_owned()),
                    confidence: 75,
                    status: PlanStatus::Review,
                    reasons: vec!["installer requires review".to_owned()],
                }],
                skipped: Vec::new(),
                errors: Vec::new(),
            },
            ScanReport {
                files: vec![ScannedFile {
                    path: source,
                    source_folder: PathBuf::from("inbox"),
                    file_name: "setup.exe".to_owned(),
                    stem: "setup".to_owned(),
                    extension: Some("exe".to_owned()),
                    size_bytes: metadata.len(),
                    modified: metadata.modified().ok(),
                    created: metadata.created().ok(),
                }],
                skipped: Vec::new(),
                errors: Vec::new(),
            },
        )
    }

    #[test]
    fn enqueue_deduplicates_same_source_signature() {
        let root = TestFolder::new("dedupe");
        let source = root.0.join("setup.exe");
        let destination = root.0.join("project/review/setup.exe");
        let queue_path = root.0.join("data/review.json");
        fs::write(&source, b"installer").expect("source should be written");
        let (plan, scan) = plan_and_scan(source, destination);

        let first = enqueue_plan(&queue_path, &plan, &scan).expect("enqueue should work");
        let second = enqueue_plan(&queue_path, &plan, &scan).expect("re-enqueue should work");

        assert_eq!(first.added.len(), 1);
        assert_eq!(second.added.len(), 0);
        assert_eq!(second.already_queued, 1);
        assert_eq!(
            load_queue(&queue_path)
                .expect("queue should load")
                .items
                .len(),
            1
        );
    }

    #[test]
    fn approve_moves_through_history_and_marks_item() {
        let root = TestFolder::new("approve");
        let source = root.0.join("setup.exe");
        let destination = root.0.join("project/review/setup.exe");
        let queue_path = root.0.join("review.json");
        let history_path = root.0.join("history.jsonl");
        fs::write(&source, b"installer").expect("source should be written");
        let (plan, scan) = plan_and_scan(source.clone(), destination.clone());
        let added = enqueue_plan(&queue_path, &plan, &scan)
            .expect("enqueue should work")
            .added;

        let approved =
            approve_item(&queue_path, &added[0].id, &history_path).expect("approval should work");

        assert_eq!(approved.item.status, ReviewStatus::Approved);
        assert!(!source.exists());
        assert_eq!(
            fs::read(destination).expect("destination should exist"),
            b"installer"
        );
        assert_eq!(
            load_batches(&history_path).expect("history should load")[0].status,
            BatchStatus::Completed
        );
    }

    #[test]
    fn reject_leaves_file_and_changed_source_becomes_stale() {
        let root = TestFolder::new("reject-stale");
        let source = root.0.join("setup.exe");
        let destination = root.0.join("project/review/setup.exe");
        let queue_path = root.0.join("review.json");
        fs::write(&source, b"installer").expect("source should be written");
        let (plan, scan) = plan_and_scan(source.clone(), destination);
        let added = enqueue_plan(&queue_path, &plan, &scan)
            .expect("enqueue should work")
            .added;

        let rejected = reject_item(&queue_path, &added[0].id).expect("reject should work");
        assert_eq!(rejected.status, ReviewStatus::Rejected);
        assert!(source.exists());

        fs::write(&source, b"changed installer bytes").expect("source should change");
        let (changed_plan, changed_scan) =
            plan_and_scan(source, root.0.join("project/review/setup-changed.exe"));
        let changed = enqueue_plan(&queue_path, &changed_plan, &changed_scan)
            .expect("changed file should queue separately")
            .added;
        fs::remove_file(&changed[0].source).expect("changed source should be removed");
        let refreshed = refresh_queue(&queue_path).expect("refresh should work");
        assert_eq!(refreshed.items[1].status, ReviewStatus::Stale);
    }
}
