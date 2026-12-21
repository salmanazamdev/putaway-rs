//! Safe execution of approved dry-run plans.
//!
//! This is the only module allowed to move files. It preflights the complete
//! batch before moving anything, never overwrites a destination, and rolls
//! back earlier moves when a later move fails.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::planner::{Plan, PlanStatus};

/// One approved file move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveOperation {
    /// Current file path.
    pub source: PathBuf,
    /// Destination file path.
    pub destination: PathBuf,
}

/// Options controlling which plan items may be applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Also apply review items that have a proposed destination.
    ///
    /// This should only be enabled after the user has seen and approved the
    /// complete dry-run plan.
    pub include_review: bool,
}

/// Result of a successful apply operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    /// Operations that were moved, in plan order.
    pub operations: Vec<MoveOperation>,
    /// Plan items that were not selected for applying.
    pub skipped: usize,
}

/// An execution failure with enough context to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecuteError {
    /// Human-readable failure details.
    pub messages: Vec<String>,
}

impl ExecuteError {
    fn one(message: String) -> Self {
        Self {
            messages: vec![message],
        }
    }
}

impl fmt::Display for ExecuteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.messages.join("\n"))
    }
}

impl std::error::Error for ExecuteError {}

/// Selects operations from a plan without moving anything.
#[must_use]
pub fn selected_operations(plan: &Plan, options: ApplyOptions) -> Vec<MoveOperation> {
    plan.items
        .iter()
        .filter(|item| {
            item.status == PlanStatus::Ready
                || (options.include_review && item.status == PlanStatus::Review)
        })
        .filter_map(|item| {
            item.destination.as_ref().map(|destination| MoveOperation {
                source: item.source.clone(),
                destination: destination.clone(),
            })
        })
        .collect()
}

/// Applies selected plan items after complete batch preflight.
///
/// Ready items are applied by default. Review items require
/// [`ApplyOptions::include_review`], which represents explicit approval of
/// the displayed plan.
///
/// # Errors
///
/// Returns [`ExecuteError`] when preflight fails or a move fails. If a move
/// fails after earlier moves succeeded, earlier moves are rolled back before
/// returning the error.
pub fn apply_plan(plan: &Plan, options: ApplyOptions) -> Result<ApplyReport, ExecuteError> {
    let operations = selected_operations(plan, options);
    let skipped = plan.items.len().saturating_sub(operations.len());
    apply_operations(&operations)?;
    Ok(ApplyReport {
        operations,
        skipped,
    })
}

/// Applies explicit move operations after complete batch preflight.
///
/// # Errors
///
/// Returns [`ExecuteError`] when preflight fails or a move fails. Partial
/// batches are rolled back in reverse order.
pub fn apply_operations(operations: &[MoveOperation]) -> Result<(), ExecuteError> {
    preflight(operations)?;

    let mut completed: Vec<&MoveOperation> = Vec::new();
    for operation in operations {
        match move_file_no_overwrite(&operation.source, &operation.destination) {
            Ok(()) => completed.push(operation),
            Err(error) => {
                let mut messages = vec![format!(
                    "could not move {} to {}: {error}",
                    operation.source.display(),
                    operation.destination.display()
                )];
                messages.extend(rollback(&completed));
                return Err(ExecuteError { messages });
            }
        }
    }

    Ok(())
}

fn preflight(operations: &[MoveOperation]) -> Result<(), ExecuteError> {
    let mut messages = Vec::new();
    let mut sources = BTreeSet::new();
    let mut destinations = BTreeSet::new();

    for operation in operations {
        let source_key = path_key(&operation.source);
        let destination_key = path_key(&operation.destination);
        if !sources.insert(source_key) {
            messages.push(format!(
                "duplicate source in batch: {}",
                operation.source.display()
            ));
        }
        if !destinations.insert(destination_key) {
            messages.push(format!(
                "duplicate destination in batch: {}",
                operation.destination.display()
            ));
        }
        if operation.source == operation.destination {
            messages.push(format!(
                "source and destination are the same: {}",
                operation.source.display()
            ));
        }

        match fs::symlink_metadata(&operation.source) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                messages.push(format!(
                    "refusing to move symlink: {}",
                    operation.source.display()
                ));
            }
            Ok(metadata) if !metadata.is_file() => {
                messages.push(format!(
                    "source is not a regular file: {}",
                    operation.source.display()
                ));
            }
            Ok(_) => {}
            Err(error) => messages.push(format!(
                "source cannot be read {}: {error}",
                operation.source.display()
            )),
        }

        if fs::symlink_metadata(&operation.destination).is_ok() {
            messages.push(format!(
                "destination already exists: {}",
                operation.destination.display()
            ));
        }
        if let Some(parent) = operation.destination.parent() {
            if parent.exists() && !parent.is_dir() {
                messages.push(format!(
                    "destination parent is not a folder: {}",
                    parent.display()
                ));
            }
        }
    }

    if messages.is_empty() {
        Ok(())
    } else {
        Err(ExecuteError { messages })
    }
}

fn rollback(completed: &[&MoveOperation]) -> Vec<String> {
    let mut messages = Vec::new();
    for operation in completed.iter().rev() {
        if let Err(error) = move_file_no_overwrite(&operation.destination, &operation.source) {
            messages.push(format!(
                "rollback failed for {} -> {}: {error}",
                operation.destination.display(),
                operation.source.display()
            ));
        }
    }
    if messages.is_empty() && !completed.is_empty() {
        messages.push(format!("rolled back {} earlier move(s)", completed.len()));
    }
    messages
}

pub(crate) fn move_file_no_overwrite(source: &Path, destination: &Path) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("destination already exists: {}", destination.display()),
        ));
    }

    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            if fs::symlink_metadata(destination).is_ok() {
                return Err(rename_error);
            }
            copy_then_remove(source, destination).map_err(|copy_error| {
                io::Error::new(
                    copy_error.kind(),
                    format!("rename failed ({rename_error}); copy fallback failed ({copy_error})"),
                )
            })
        }
    }
}

fn copy_then_remove(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    let permissions = input.metadata()?.permissions();
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;

    let copy_result = (|| {
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read])?;
        }
        output.sync_all()?;
        fs::set_permissions(destination, permissions)
    })();

    if let Err(error) = copy_result {
        drop(output);
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    drop(output);
    drop(input);

    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

impl From<io::Error> for ExecuteError {
    fn from(error: io::Error) -> Self {
        Self::one(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{ApplyOptions, MoveOperation, apply_operations, apply_plan};
    use crate::planner::{Plan, PlanItem, PlanStatus};

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-executor-{name}-{}-{unique}",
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

    fn item(source: PathBuf, destination: PathBuf, status: PlanStatus) -> PlanItem {
        PlanItem {
            source,
            destination: Some(destination),
            project_id: Some("project".to_owned()),
            category_id: Some("image".to_owned()),
            confidence: 90,
            status,
            reasons: Vec::new(),
        }
    }

    #[test]
    fn applies_ready_items_and_skips_review_by_default() {
        let root = TestFolder::new("ready");
        let ready_source = root.0.join("ready.txt");
        let review_source = root.0.join("review.txt");
        fs::write(&ready_source, b"ready").expect("ready source should be written");
        fs::write(&review_source, b"review").expect("review source should be written");
        let plan = Plan {
            items: vec![
                item(
                    ready_source.clone(),
                    root.0.join("project/ready.txt"),
                    PlanStatus::Ready,
                ),
                item(
                    review_source.clone(),
                    root.0.join("project/review.txt"),
                    PlanStatus::Review,
                ),
            ],
            skipped: Vec::new(),
            errors: Vec::new(),
        };

        let report = apply_plan(&plan, ApplyOptions::default()).expect("apply should succeed");

        assert_eq!(report.operations.len(), 1);
        assert_eq!(report.skipped, 1);
        assert!(!ready_source.exists());
        assert_eq!(
            fs::read(root.0.join("project/ready.txt")).expect("destination should be readable"),
            b"ready"
        );
        assert!(review_source.exists());
    }

    #[test]
    fn include_review_applies_approved_review_items() {
        let root = TestFolder::new("review");
        let source = root.0.join("review.txt");
        fs::write(&source, b"review").expect("source should be written");
        let plan = Plan {
            items: vec![item(
                source,
                root.0.join("project/review.txt"),
                PlanStatus::Review,
            )],
            skipped: Vec::new(),
            errors: Vec::new(),
        };

        let report = apply_plan(
            &plan,
            ApplyOptions {
                include_review: true,
            },
        )
        .expect("approved review apply should succeed");

        assert_eq!(report.operations.len(), 1);
        assert!(root.0.join("project/review.txt").exists());
    }

    #[test]
    fn existing_destination_blocks_entire_batch() {
        let root = TestFolder::new("collision");
        let first_source = root.0.join("first.txt");
        let second_source = root.0.join("second.txt");
        let existing = root.0.join("project/second.txt");
        fs::create_dir_all(existing.parent().expect("destination should have a parent"))
            .expect("destination folder should be created");
        fs::write(&first_source, b"first").expect("first source should be written");
        fs::write(&second_source, b"second").expect("second source should be written");
        fs::write(&existing, b"existing").expect("existing destination should be written");

        let result = apply_operations(&[
            MoveOperation {
                source: first_source.clone(),
                destination: root.0.join("project/first.txt"),
            },
            MoveOperation {
                source: second_source.clone(),
                destination: existing.clone(),
            },
        ]);

        assert!(result.is_err());
        assert!(first_source.exists());
        assert!(second_source.exists());
        assert_eq!(
            fs::read(existing).expect("existing file should remain"),
            b"existing"
        );
    }
}
