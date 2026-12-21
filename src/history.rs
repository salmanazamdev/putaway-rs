//! Append-only batch history and undo.
//!
//! History is stored as versioned JSON Lines. A batch intent record is
//! appended before files move, followed by a completion or failure record.
//! Undo appends another record instead of rewriting history.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::executor::{
    ApplyOptions, ApplyReport, ExecuteError, MoveOperation, apply_operations, selected_operations,
};
use crate::planner::Plan;

/// Current history record format version.
pub const HISTORY_VERSION: u32 = 1;

/// Lifecycle state of an applied batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    /// Intent was recorded but completion was not.
    Applying,
    /// Batch completed and can be undone.
    Completed,
    /// Batch failed and was rolled back where possible.
    Failed,
    /// Batch was undone.
    Undone,
}

/// One recorded batch of file moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Unique batch identifier.
    pub id: String,
    /// Unix timestamp in seconds when the batch started.
    pub created_at_unix_seconds: u64,
    /// Moves in the batch.
    pub operations: Vec<MoveOperation>,
    /// Current reconstructed status.
    pub status: BatchStatus,
}

/// Result of applying a plan with history recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedApplyReport {
    /// Batch identifier, or `None` when no files were selected.
    pub batch_id: Option<String>,
    /// Executor report.
    pub report: ApplyReport,
}

/// Result of undoing a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport {
    /// Batch that was undone.
    pub batch_id: String,
    /// Reverse moves that restored original paths.
    pub operations: Vec<MoveOperation>,
}

/// A history read, write, or undo failure.
#[derive(Debug)]
pub enum HistoryError {
    /// Filesystem or JSON failure.
    Message(String),
    /// Executor failure during apply or undo.
    Execute(ExecuteError),
    /// No completed batch is available to undo.
    NothingToUndo,
}

impl fmt::Display for HistoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => write!(formatter, "{message}"),
            Self::Execute(error) => write!(formatter, "{error}"),
            Self::NothingToUndo => write!(formatter, "no completed batch to undo"),
        }
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Execute(error) => Some(error),
            Self::Message(_) | Self::NothingToUndo => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HistoryRecord {
    #[serde(rename = "batch_started")]
    Started {
        version: u32,
        batch_id: String,
        created_at_unix_seconds: u64,
        operations: Vec<RecordedOperation>,
    },
    #[serde(rename = "batch_completed")]
    Completed { version: u32, batch_id: String },
    #[serde(rename = "batch_failed")]
    Failed {
        version: u32,
        batch_id: String,
        error: String,
    },
    #[serde(rename = "batch_undone")]
    Undone { version: u32, batch_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecordedOperation {
    source: PathBuf,
    destination: PathBuf,
}

impl From<&MoveOperation> for RecordedOperation {
    fn from(operation: &MoveOperation) -> Self {
        Self {
            source: operation.source.clone(),
            destination: operation.destination.clone(),
        }
    }
}

impl From<RecordedOperation> for MoveOperation {
    fn from(operation: RecordedOperation) -> Self {
        Self {
            source: operation.source,
            destination: operation.destination,
        }
    }
}

/// Returns the platform-appropriate default history file path.
#[must_use]
pub fn default_history_path() -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(app_data) = env::var_os("APPDATA") {
            return PathBuf::from(app_data)
                .join("Putaway")
                .join("history.jsonl");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Application Support/Putaway/history.jsonl");
        }
    } else if let Some(data_home) = env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(data_home).join("putaway/history.jsonl");
    } else if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/putaway/history.jsonl");
    }

    PathBuf::from(".putaway-history.jsonl")
}

/// Applies a plan and records the batch in append-only history.
///
/// # Errors
///
/// Returns [`HistoryError`] when history cannot be written or execution
/// fails. The intent record is written before any file moves.
pub fn apply_plan_with_history(
    plan: &Plan,
    options: ApplyOptions,
    history_path: &Path,
) -> Result<RecordedApplyReport, HistoryError> {
    let operations = selected_operations(plan, options);
    let skipped = plan.items.len().saturating_sub(operations.len());
    apply_operations_with_history(operations, skipped, history_path)
}

/// Applies explicit operations and records the batch in append-only history.
///
/// This is used for individually approved review-queue items. The intent
/// record is written before any file moves.
///
/// # Errors
///
/// Returns [`HistoryError`] when history cannot be written or execution
/// fails.
pub fn apply_operations_with_history(
    operations: Vec<MoveOperation>,
    skipped: usize,
    history_path: &Path,
) -> Result<RecordedApplyReport, HistoryError> {
    if operations.is_empty() {
        return Ok(RecordedApplyReport {
            batch_id: None,
            report: ApplyReport {
                operations,
                skipped,
            },
        });
    }

    let batch_id = new_batch_id();
    append_record(
        history_path,
        &HistoryRecord::Started {
            version: HISTORY_VERSION,
            batch_id: batch_id.clone(),
            created_at_unix_seconds: unix_seconds(),
            operations: operations.iter().map(RecordedOperation::from).collect(),
        },
    )?;

    match apply_operations(&operations) {
        Ok(()) => {
            append_record(
                history_path,
                &HistoryRecord::Completed {
                    version: HISTORY_VERSION,
                    batch_id: batch_id.clone(),
                },
            )?;
            Ok(RecordedApplyReport {
                batch_id: Some(batch_id),
                report: ApplyReport {
                    operations,
                    skipped,
                },
            })
        }
        Err(error) => {
            let _ = append_record(
                history_path,
                &HistoryRecord::Failed {
                    version: HISTORY_VERSION,
                    batch_id,
                    error: error.to_string(),
                },
            );
            Err(HistoryError::Execute(error))
        }
    }
}

/// Loads and reconstructs batches from history, oldest first.
///
/// A missing history file is treated as empty history.
///
/// # Errors
///
/// Returns [`HistoryError`] when the file cannot be read or a record is
/// malformed or uses an unsupported version.
pub fn load_batches(history_path: &Path) -> Result<Vec<Batch>, HistoryError> {
    let contents = match fs::read_to_string(history_path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(HistoryError::Message(format!(
                "could not read history {}: {error}",
                history_path.display()
            )));
        }
    };

    let mut order = Vec::new();
    let mut batches: BTreeMap<String, Batch> = BTreeMap::new();

    for (index, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: HistoryRecord = serde_json::from_str(line).map_err(|error| {
            HistoryError::Message(format!(
                "invalid history record on line {}: {error}",
                index + 1
            ))
        })?;
        validate_record_version(&record, index + 1)?;

        match record {
            HistoryRecord::Started {
                batch_id,
                created_at_unix_seconds,
                operations,
                ..
            } => {
                order.push(batch_id.clone());
                batches.insert(
                    batch_id.clone(),
                    Batch {
                        id: batch_id,
                        created_at_unix_seconds,
                        operations: operations.into_iter().map(MoveOperation::from).collect(),
                        status: BatchStatus::Applying,
                    },
                );
            }
            HistoryRecord::Completed { batch_id, .. } => {
                if let Some(batch) = batches.get_mut(&batch_id) {
                    batch.status = BatchStatus::Completed;
                }
            }
            HistoryRecord::Failed { batch_id, .. } => {
                if let Some(batch) = batches.get_mut(&batch_id) {
                    batch.status = BatchStatus::Failed;
                }
            }
            HistoryRecord::Undone { batch_id, .. } => {
                if let Some(batch) = batches.get_mut(&batch_id) {
                    batch.status = BatchStatus::Undone;
                }
            }
        }
    }

    Ok(order
        .into_iter()
        .filter_map(|batch_id| batches.remove(&batch_id))
        .collect())
}

/// Undoes the most recent completed batch.
///
/// Original paths must currently be free. Undo never overwrites a file that
/// appeared at an original path after the batch was applied.
///
/// # Errors
///
/// Returns [`HistoryError`] when there is nothing to undo, history cannot be
/// read or written, or reverse moves fail preflight or execution.
pub fn undo_last_batch(history_path: &Path) -> Result<UndoReport, HistoryError> {
    let batches = load_batches(history_path)?;
    let batch = batches
        .into_iter()
        .rev()
        .find(|batch| batch.status == BatchStatus::Completed)
        .ok_or(HistoryError::NothingToUndo)?;

    let reverse_operations: Vec<MoveOperation> = batch
        .operations
        .iter()
        .rev()
        .map(|operation| MoveOperation {
            source: operation.destination.clone(),
            destination: operation.source.clone(),
        })
        .collect();

    apply_operations(&reverse_operations).map_err(HistoryError::Execute)?;
    append_record(
        history_path,
        &HistoryRecord::Undone {
            version: HISTORY_VERSION,
            batch_id: batch.id.clone(),
        },
    )?;

    Ok(UndoReport {
        batch_id: batch.id,
        operations: reverse_operations,
    })
}

fn append_record(history_path: &Path, record: &HistoryRecord) -> Result<(), HistoryError> {
    if let Some(parent) = history_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                HistoryError::Message(format!(
                    "could not create history folder {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }

    let line = serde_json::to_string(record).map_err(|error| {
        HistoryError::Message(format!("could not serialize history record: {error}"))
    })?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(history_path)
        .map_err(|error| {
            HistoryError::Message(format!(
                "could not open history {}: {error}",
                history_path.display()
            ))
        })?;
    writeln!(file, "{line}").map_err(|error| {
        HistoryError::Message(format!(
            "could not write history {}: {error}",
            history_path.display()
        ))
    })?;
    file.sync_all().map_err(|error| {
        HistoryError::Message(format!(
            "could not sync history {}: {error}",
            history_path.display()
        ))
    })
}

fn validate_record_version(record: &HistoryRecord, line: usize) -> Result<(), HistoryError> {
    let version = match record {
        HistoryRecord::Started { version, .. }
        | HistoryRecord::Completed { version, .. }
        | HistoryRecord::Failed { version, .. }
        | HistoryRecord::Undone { version, .. } => *version,
    };
    if version == HISTORY_VERSION {
        Ok(())
    } else {
        Err(HistoryError::Message(format!(
            "unsupported history version {version} on line {line}"
        )))
    }
}

fn new_batch_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("{nanos}-{}", std::process::id())
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{BatchStatus, apply_plan_with_history, load_batches, undo_last_batch};
    use crate::executor::ApplyOptions;
    use crate::planner::{Plan, PlanItem, PlanStatus};

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-history-{name}-{}-{unique}",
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

    fn plan(source: PathBuf, destination: PathBuf) -> Plan {
        Plan {
            items: vec![PlanItem {
                source,
                destination: Some(destination),
                project_id: Some("project".to_owned()),
                category_id: Some("image".to_owned()),
                confidence: 90,
                status: PlanStatus::Ready,
                reasons: Vec::new(),
            }],
            skipped: Vec::new(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn apply_records_history_and_undo_restores_exact_path() {
        let root = TestFolder::new("undo");
        let source = root.0.join("Screenshot (1).png");
        let destination = root.0.join("project/evidence/screenshot.png");
        let history = root.0.join("data/history.jsonl");
        fs::write(&source, b"image").expect("source should be written");

        let applied = apply_plan_with_history(
            &plan(source.clone(), destination.clone()),
            ApplyOptions::default(),
            &history,
        )
        .expect("apply should succeed");
        assert!(applied.batch_id.is_some());
        assert!(!source.exists());
        assert!(destination.exists());

        let batches = load_batches(&history).expect("history should load");
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].status, BatchStatus::Completed);

        let undone = undo_last_batch(&history).expect("undo should succeed");
        assert_eq!(undone.operations.len(), 1);
        assert_eq!(
            fs::read(&source).expect("restored source should be readable"),
            b"image"
        );
        assert!(!destination.exists());
        assert_eq!(
            load_batches(&history).expect("history should reload")[0].status,
            BatchStatus::Undone
        );
    }

    #[test]
    fn undo_never_overwrites_new_file_at_original_path() {
        let root = TestFolder::new("occupied");
        let source = root.0.join("file.txt");
        let destination = root.0.join("project/file.txt");
        let history = root.0.join("history.jsonl");
        fs::write(&source, b"original").expect("source should be written");
        apply_plan_with_history(
            &plan(source.clone(), destination.clone()),
            ApplyOptions::default(),
            &history,
        )
        .expect("apply should succeed");
        fs::write(&source, b"new file").expect("new original-path file should be written");

        let result = undo_last_batch(&history);

        assert!(result.is_err());
        assert_eq!(
            fs::read(&source).expect("new file should remain"),
            b"new file"
        );
        assert_eq!(
            fs::read(&destination).expect("moved file should remain"),
            b"original"
        );
    }
}
