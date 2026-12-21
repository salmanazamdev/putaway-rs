//! Configuration models for Putaway.
//!
//! These types describe the user's rules without performing any filesystem
//! work. Parsing and validation are layered on top of the models so the
//! planner can rely on a small, explicit configuration shape.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// The current configuration format version understood by Putaway.
pub const CURRENT_VERSION: u32 = 1;

/// A complete Putaway configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Configuration format version.
    pub version: u32,
    /// Whether confident matches may be organized automatically.
    pub mode: Mode,
    /// The project that receives files when no stronger rule wins.
    pub active_project: Option<String>,
    /// Inbox folders and watcher safety settings.
    pub watch: WatchConfig,
    /// Deterministic destination naming settings.
    pub naming: NamingConfig,
    /// Projects files can be routed into.
    pub projects: Vec<Project>,
    /// File categories used to choose a folder inside a project.
    pub categories: Vec<Category>,
    /// Explicit rules that outrank ordinary classification.
    pub rules: Vec<Rule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            mode: Mode::default(),
            active_project: None,
            watch: WatchConfig::default(),
            naming: NamingConfig::default(),
            projects: Vec::new(),
            categories: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl Config {
    /// Finds a project by its stable identifier.
    #[must_use]
    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    /// Finds a category by its stable identifier.
    #[must_use]
    pub fn category(&self, id: &str) -> Option<&Category> {
        self.categories.iter().find(|category| category.id == id)
    }

    /// Returns the configured active project, if it exists.
    #[must_use]
    pub fn active_project(&self) -> Option<&Project> {
        self.active_project
            .as_deref()
            .and_then(|id| self.project(id))
    }
}

/// How aggressively Putaway may act on confident classifications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// Show or queue decisions without moving files automatically.
    #[default]
    Review,
    /// Move only decisions that pass the planner's confidence checks.
    Auto,
}

/// Inbox folders and file-stability settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchConfig {
    /// Folders whose new files Putaway may classify.
    pub folders: Vec<PathBuf>,
    /// Extensions that identify incomplete or temporary files.
    pub ignore_extensions: Vec<String>,
    /// Seconds a file must remain unchanged before it is considered stable.
    pub stable_for_seconds: u64,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            ignore_extensions: ["crdownload", "part", "partial", "tmp", "temp", "download"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            stable_for_seconds: 5,
        }
    }
}

/// Deterministic destination naming settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingConfig {
    /// Template containing variables such as `{date}`, `{project_slug}`,
    /// `{slug}`, and `{ext}`.
    pub template: String,
    /// Whether generated destination names are lowercased.
    pub lowercase: bool,
}

impl Default for NamingConfig {
    fn default() -> Self {
        Self {
            template: "{date}_{project_slug}_{slug}.{ext}".to_owned(),
            lowercase: true,
        }
    }
}

/// A project that can receive organized files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Stable identifier used by rules and the active-project setting.
    pub id: String,
    /// Human-readable project name.
    pub name: String,
    /// Optional short name used in generated filenames.
    pub slug: Option<String>,
    /// Root folder for the project.
    pub root: PathBuf,
    /// Filename keywords that can override the active project.
    pub keywords: Vec<String>,
    /// Category-to-folder overrides inside this project.
    pub folders: BTreeMap<String, PathBuf>,
}

impl Project {
    /// Returns the filename slug, falling back to the project identifier.
    #[must_use]
    pub fn slug(&self) -> &str {
        self.slug.as_deref().unwrap_or(&self.id)
    }
}

/// A kind of file and the folder it normally belongs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    /// Stable identifier used by rules and project folder overrides.
    pub id: String,
    /// Default folder, relative to a project root.
    pub folder: PathBuf,
    /// Higher-priority categories are considered first.
    pub priority: i32,
    /// File extensions belonging to this category, without leading dots.
    pub extensions: Vec<String>,
    /// Filename keywords that support this category.
    pub keywords: Vec<String>,
    /// Source-folder fragments that support this category.
    pub source_folder_contains: Vec<String>,
    /// Exact image width required by this category, when set.
    pub exact_width: Option<u32>,
    /// Exact image height required by this category, when set.
    pub exact_height: Option<u32>,
    /// Whether a keyword must match in addition to other signals.
    pub require_keyword: bool,
    /// What Putaway should do when this category wins.
    pub action: CategoryAction,
}

/// The action attached to a category.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CategoryAction {
    /// Continue through the normal planning and safety checks.
    #[default]
    Organize,
    /// Always ask the user before organizing the file.
    Review,
    /// Leave matching files alone.
    Ignore,
}

/// An explicit user rule that outranks ordinary classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Human-readable explanation shown in dry-run plans.
    pub name: String,
    /// Higher-priority rules are considered first.
    pub priority: i32,
    /// Filename fragments that trigger the rule.
    pub filename_contains: Vec<String>,
    /// File extensions that trigger the rule, without leading dots.
    pub extensions: Vec<String>,
    /// Destination project identifier, when the rule chooses a project.
    pub project: Option<String>,
    /// Destination category identifier, when the rule chooses a category.
    pub category: Option<String>,
    /// Destination folder override, relative to the project root.
    pub folder: Option<PathBuf>,
    /// What Putaway should do when the rule matches.
    pub action: RuleAction,
}

/// The action attached to an explicit rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuleAction {
    /// Continue through the normal planning and safety checks.
    #[default]
    Move,
    /// Always ask the user before organizing the file.
    Review,
    /// Leave matching files alone.
    Ignore,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{CategoryAction, Config, Mode, Project, RuleAction};

    #[test]
    fn defaults_are_conservative() {
        let config = Config::default();

        assert_eq!(config.version, 1);
        assert_eq!(config.mode, Mode::Review);
        assert_eq!(config.watch.stable_for_seconds, 5);
        assert!(config.watch.ignore_extensions.contains(&"part".to_owned()));
        assert_eq!(config.naming.template, "{date}_{project_slug}_{slug}.{ext}");
        assert_eq!(CategoryAction::default(), CategoryAction::Organize);
        assert_eq!(RuleAction::default(), RuleAction::Move);
    }

    #[test]
    fn project_slug_falls_back_to_id() {
        let project = Project {
            id: "video-project".to_owned(),
            name: "Video Project".to_owned(),
            slug: None,
            root: "~/Projects/video-project".into(),
            keywords: Vec::new(),
            folders: BTreeMap::default(),
        };

        assert_eq!(project.slug(), "video-project");
    }
}
