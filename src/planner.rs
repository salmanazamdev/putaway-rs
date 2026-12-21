//! Dry-run plan construction.
//!
//! The planner combines scanner metadata, classifier suggestions, naming,
//! project folder overrides, mode, and collision checks. It only reads
//! whether destination paths exist; it never creates folders or moves files.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::classifier::{Classification, DecisionAction, classify};
use crate::config::{Config, Mode, ValidationError};
use crate::duplicates::files_are_exact_duplicates;
use crate::naming::{
    NamingContext, NamingError, descriptive_slug, destination_file_name, numbered_file_name,
};
use crate::scanner::{ScanError, ScanReport, ScannedFile, SkippedEntry, expand_path};

/// Status of one dry-run plan item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    /// Ready for a future executor after user approval.
    Ready,
    /// Needs a human decision before organizing.
    Review,
    /// Deliberately ignored by a rule or category.
    Ignore,
    /// Left alone because evidence is insufficient or it is already placed.
    Leave,
}

/// One proposed file operation in a dry-run plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    /// Current file path.
    pub source: PathBuf,
    /// Proposed destination, when a project and category were chosen.
    pub destination: Option<PathBuf>,
    /// Suggested project identifier.
    pub project_id: Option<String>,
    /// Suggested category identifier.
    pub category_id: Option<String>,
    /// Classifier confidence from 0 to 100.
    pub confidence: u8,
    /// Planner status after mode and collision checks.
    pub status: PlanStatus,
    /// Human-readable reasons.
    pub reasons: Vec<String>,
}

/// Counts for a dry-run plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanSummary {
    /// Items ready after approval.
    pub ready: usize,
    /// Items needing review.
    pub review: usize,
    /// Items deliberately ignored.
    pub ignore: usize,
    /// Items left alone.
    pub leave: usize,
    /// Scanner entries skipped before classification.
    pub skipped: usize,
    /// Scanner read errors.
    pub errors: usize,
}

/// A complete dry-run plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Proposed operations in scanner order.
    pub items: Vec<PlanItem>,
    /// Entries skipped by the scanner.
    pub skipped: Vec<SkippedEntry>,
    /// Scanner read errors.
    pub errors: Vec<ScanError>,
}

impl Plan {
    /// Returns status counts for display and automation.
    #[must_use]
    pub fn summary(&self) -> PlanSummary {
        let mut summary = PlanSummary {
            skipped: self.skipped.len(),
            errors: self.errors.len(),
            ..PlanSummary::default()
        };
        for item in &self.items {
            match item.status {
                PlanStatus::Ready => summary.ready += 1,
                PlanStatus::Review => summary.review += 1,
                PlanStatus::Ignore => summary.ignore += 1,
                PlanStatus::Leave => summary.leave += 1,
            }
        }
        summary
    }
}

/// An error that prevents building a dry-run plan.
#[derive(Debug)]
pub enum PlanError {
    /// Configuration validation failed.
    InvalidConfig(ValidationError),
    /// Naming template rendering failed.
    Naming(NamingError),
    /// Supplied date is not in `YYYY-MM-DD` form.
    InvalidDate(String),
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(error) => write!(formatter, "{error}"),
            Self::Naming(error) => write!(formatter, "{error}"),
            Self::InvalidDate(date) => {
                write!(formatter, "date must use YYYY-MM-DD form: {date}")
            }
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidConfig(error) => Some(error),
            Self::Naming(error) => Some(error),
            Self::InvalidDate(_) => None,
        }
    }
}

/// Builds a dry-run plan for scanned files.
///
/// `date` is supplied by the caller so planning remains deterministic in
/// tests and scheduled runs. It must use `YYYY-MM-DD` form.
///
/// # Errors
///
/// Returns [`PlanError`] when the configuration is invalid, the date is
/// malformed, or a naming template cannot be rendered.
pub fn build_plan(config: &Config, scan: &ScanReport, date: &str) -> Result<Plan, PlanError> {
    config.validate().map_err(PlanError::InvalidConfig)?;
    if !is_valid_date(date) {
        return Err(PlanError::InvalidDate(date.to_owned()));
    }

    let mut items = Vec::with_capacity(scan.files.len());
    let mut reserved_destinations: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut sequence_counts: BTreeMap<String, u32> = BTreeMap::new();

    for file in &scan.files {
        let classification = classify(config, file);
        let item = build_item(
            config,
            file,
            classification,
            date,
            &mut reserved_destinations,
            &mut sequence_counts,
        )?;
        items.push(item);
    }

    Ok(Plan {
        items,
        skipped: scan.skipped.clone(),
        errors: scan.errors.clone(),
    })
}

fn build_item(
    config: &Config,
    file: &ScannedFile,
    classification: Classification,
    date: &str,
    reserved_destinations: &mut BTreeMap<String, PathBuf>,
    sequence_counts: &mut BTreeMap<String, u32>,
) -> Result<PlanItem, PlanError> {
    let mut reasons = classification.reasons.clone();
    let mut status = match classification.action {
        DecisionAction::Organize => PlanStatus::Ready,
        DecisionAction::Review => PlanStatus::Review,
        DecisionAction::Ignore => PlanStatus::Ignore,
        DecisionAction::Leave => PlanStatus::Leave,
    };

    if status == PlanStatus::Ready && config.mode == Mode::Review {
        status = PlanStatus::Review;
        reasons.push("configuration mode is review, so nothing moves automatically".to_owned());
    }

    let (destination, exact_duplicate) = if matches!(status, PlanStatus::Ready | PlanStatus::Review)
    {
        destination_for(
            config,
            file,
            &classification,
            date,
            reserved_destinations,
            sequence_counts,
            &mut reasons,
        )?
    } else {
        (None, false)
    };
    if exact_duplicate {
        status = PlanStatus::Review;
    }

    if destination.as_deref() == Some(file.path.as_path()) {
        status = PlanStatus::Leave;
        reasons.push("file is already at its planned destination".to_owned());
    }

    Ok(PlanItem {
        source: file.path.clone(),
        destination,
        project_id: classification.project_id,
        category_id: classification.category_id,
        confidence: classification.confidence,
        status,
        reasons,
    })
}

fn destination_for(
    config: &Config,
    file: &ScannedFile,
    classification: &Classification,
    date: &str,
    reserved_destinations: &mut BTreeMap<String, PathBuf>,
    sequence_counts: &mut BTreeMap<String, u32>,
    reasons: &mut Vec<String>,
) -> Result<(Option<PathBuf>, bool), PlanError> {
    let (Some(project_id), Some(category_id)) = (
        classification.project_id.as_deref(),
        classification.category_id.as_deref(),
    ) else {
        return Ok((None, false));
    };
    let (Some(project), Some(category)) =
        (config.project(project_id), config.category(category_id))
    else {
        return Ok((None, false));
    };

    let folder = classification
        .folder_override
        .clone()
        .or_else(|| project.folders.get(category_id).cloned())
        .unwrap_or_else(|| category.folder.clone());
    let destination_folder = expand_path(&project.root).join(folder);
    let slug = descriptive_slug(&file.stem, category_id);
    let sequence = if config.naming.template.contains("{seq}") {
        let key = format!(
            "{}|{}|{}",
            destination_folder.to_string_lossy().to_lowercase(),
            slug,
            file.extension.as_deref().unwrap_or_default()
        );
        let count = sequence_counts.entry(key).or_insert(0);
        *count += 1;
        Some(*count)
    } else {
        None
    };

    let file_name = destination_file_name(
        &config.naming,
        &NamingContext {
            date: date.to_owned(),
            project: project.id.clone(),
            project_slug: project.slug().to_owned(),
            category: category.id.clone(),
            slug,
            sequence,
            extension: file.extension.clone().unwrap_or_default(),
        },
    )
    .map_err(PlanError::Naming)?;

    let destination = reserve_destination(
        &destination_folder,
        &file_name,
        &file.path,
        reserved_destinations,
        reasons,
    );
    let exact_duplicate = destination.is_none();
    Ok((destination, exact_duplicate))
}

fn reserve_destination(
    folder: &Path,
    file_name: &str,
    source: &Path,
    reserved_destinations: &mut BTreeMap<String, PathBuf>,
    reasons: &mut Vec<String>,
) -> Option<PathBuf> {
    let mut candidate = folder.join(file_name);
    let mut number = 1_u32;

    loop {
        if candidate == source {
            reserved_destinations.insert(destination_key(&candidate), source.to_path_buf());
            return Some(candidate);
        }

        let existing_duplicate = if candidate.is_file() {
            match files_are_exact_duplicates(source, &candidate) {
                Ok(true) => Some(candidate.clone()),
                Ok(false) => None,
                Err(error) => {
                    reasons.push(format!(
                        "could not compare existing destination {}: {error}",
                        candidate.display()
                    ));
                    None
                }
            }
        } else if let Some(reserved_source) =
            reserved_destinations.get(&destination_key(&candidate))
        {
            match files_are_exact_duplicates(source, reserved_source) {
                Ok(true) => Some(candidate.clone()),
                Ok(false) => None,
                Err(error) => {
                    reasons.push(format!(
                        "could not compare reserved destination {}: {error}",
                        candidate.display()
                    ));
                    None
                }
            }
        } else {
            None
        };

        if let Some(duplicate_path) = existing_duplicate {
            reasons.push(format!(
                "exact duplicate already planned or present at {}; review before moving",
                duplicate_path.display()
            ));
            return None;
        }

        if !candidate.exists() && !reserved_destinations.contains_key(&destination_key(&candidate))
        {
            break;
        }
        number += 1;
        candidate = folder.join(numbered_file_name(file_name, number));
    }

    if number > 1 {
        reasons.push(format!(
            "destination name already exists or is reserved; using {}",
            candidate
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        ));
    }
    reserved_destinations.insert(destination_key(&candidate), source.to_path_buf());
    Some(candidate)
}

fn destination_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn is_valid_date(date: &str) -> bool {
    let parts: Vec<&str> = date.split('-').collect();
    parts.len() == 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts
            .iter()
            .all(|part| part.chars().all(|character| character.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{PlanStatus, build_plan};
    use crate::config::Config;
    use crate::scanner::{ScanReport, ScannedFile};

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-planner-{name}-{}-{unique}",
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

    fn config(root: &std::path::Path, mode: &str) -> Config {
        let root = root.to_string_lossy().replace('\\', "/");
        Config::from_toml_str(&format!(
            r#"
            version = 1
            mode = "{mode}"
            active_project = "video-project"

            [watch]
            folders = ["~/Downloads", "~/Pictures/Screenshots"]

            [[projects]]
            id = "video-project"
            name = "Video Project"
            slug = "video"
            root = "{root}"
            keywords = ["thumbnail"]

            [projects.folders]
            screenshot = "evidence"

            [[categories]]
            id = "screenshot"
            folder = "screenshots"
            priority = 900
            extensions = ["png"]
            source_folder_contains = ["screenshots"]

            [[categories]]
            id = "image"
            folder = "assets"
            priority = 500
            extensions = ["png", "jpg"]
            "#
        ))
        .expect("test config should parse")
    }

    fn scanned(stem: &str, extension: &str, source_folder: &str) -> ScannedFile {
        ScannedFile {
            path: PathBuf::from(source_folder).join(format!("{stem}.{extension}")),
            source_folder: PathBuf::from(source_folder),
            file_name: format!("{stem}.{extension}"),
            stem: stem.to_owned(),
            extension: Some(extension.to_owned()),
            size_bytes: 10,
            modified: None,
            created: None,
        }
    }

    #[test]
    fn review_mode_proposes_destination_without_ready_status() {
        let root = TestFolder::new("review");
        let scan = ScanReport {
            files: vec![scanned(
                "Screenshot_20261221",
                "png",
                "/home/example/Pictures/Screenshots",
            )],
            ..ScanReport::default()
        };

        let plan =
            build_plan(&config(&root.0, "review"), &scan, "2026-12-21").expect("plan should build");

        assert_eq!(plan.items[0].status, PlanStatus::Review);
        assert_eq!(
            plan.items[0].destination,
            Some(root.0.join("evidence/2026-12-21_video_screenshot.png"))
        );
        assert_eq!(plan.summary().review, 1);
    }

    #[test]
    fn auto_mode_marks_confident_item_ready() {
        let root = TestFolder::new("auto");
        let scan = ScanReport {
            files: vec![scanned(
                "Screenshot_20261221",
                "png",
                "/home/example/Pictures/Screenshots",
            )],
            ..ScanReport::default()
        };

        let plan =
            build_plan(&config(&root.0, "auto"), &scan, "2026-12-21").expect("plan should build");

        assert_eq!(plan.items[0].status, PlanStatus::Ready);
        assert_eq!(plan.summary().ready, 1);
    }

    #[test]
    fn collisions_are_numbered_inside_plan_and_on_disk() {
        let root = TestFolder::new("collision");
        fs::create_dir_all(root.0.join("evidence")).expect("evidence folder should be created");
        fs::write(
            root.0.join("evidence/2026-12-21_video_screenshot.png"),
            b"existing",
        )
        .expect("existing destination should be written");
        let scan = ScanReport {
            files: vec![
                scanned(
                    "Screenshot_20261221_1",
                    "png",
                    "/home/example/Pictures/Screenshots",
                ),
                scanned(
                    "Screenshot_20261221_2",
                    "png",
                    "/home/example/Pictures/Screenshots",
                ),
            ],
            ..ScanReport::default()
        };

        let plan =
            build_plan(&config(&root.0, "auto"), &scan, "2026-12-21").expect("plan should build");

        assert_eq!(
            plan.items[0].destination,
            Some(root.0.join("evidence/2026-12-21_video_screenshot-02.png"))
        );
        assert_eq!(
            plan.items[1].destination,
            Some(root.0.join("evidence/2026-12-21_video_screenshot-03.png"))
        );
    }
    #[test]
    fn exact_duplicate_destination_requires_review_without_move() {
        let root = TestFolder::new("duplicate");
        let source_folder = root.0.join("inbox/Screenshots");
        fs::create_dir_all(&source_folder).expect("source folder should be created");
        fs::create_dir_all(root.0.join("evidence")).expect("evidence folder should be created");
        fs::write(source_folder.join("Screenshot_20261221.png"), b"same image")
            .expect("source should be written");
        fs::write(
            root.0.join("evidence/2026-12-21_video_screenshot.png"),
            b"same image",
        )
        .expect("existing duplicate should be written");
        let scan = ScanReport {
            files: vec![scanned(
                "Screenshot_20261221",
                "png",
                &source_folder.to_string_lossy(),
            )],
            ..ScanReport::default()
        };

        let plan =
            build_plan(&config(&root.0, "auto"), &scan, "2026-12-21").expect("plan should build");

        assert_eq!(plan.items[0].status, PlanStatus::Review);
        assert_eq!(plan.items[0].destination, None);
        assert!(
            plan.items[0]
                .reasons
                .iter()
                .any(|reason| reason.contains("exact duplicate"))
        );
    }
}
