//! Configuration models for Putaway.
//!
//! These types describe the user's rules without performing any filesystem
//! work. Parsing and validation are layered on top of the models so the
//! planner can rely on a small, explicit configuration shape.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

/// The current configuration format version understood by Putaway.
pub const CURRENT_VERSION: u32 = 1;

/// A complete Putaway configuration.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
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

    /// Parses a configuration from TOML text.
    ///
    /// Unknown fields are rejected so spelling mistakes do not silently
    /// disable a rule. Semantic checks, such as duplicate identifiers and
    /// broken references, are performed separately by validation.
    ///
    /// # Errors
    ///
    /// Returns [`ParseError`] when the TOML is malformed or does not match
    /// the configuration schema.
    pub fn from_toml_str(input: &str) -> Result<Self, ParseError> {
        toml::from_str(input).map_err(ParseError)
    }

    /// Checks the configuration for broken references and unsafe values.
    ///
    /// Validation collects every problem it can find instead of stopping at
    /// the first one, so a user can fix a configuration in one pass.
    ///
    /// # Errors
    ///
    /// Returns [`ValidationError`] containing all detected issues.
    pub fn validate(&self) -> Result<(), ValidationError> {
        let mut issues = Vec::new();

        if self.version != CURRENT_VERSION {
            issues.push(format!(
                "unsupported config version {}; expected {CURRENT_VERSION}",
                self.version
            ));
        }

        if self.watch.folders.is_empty() {
            issues.push("watch.folders must contain at least one folder".to_owned());
        }
        check_duplicates(
            &mut issues,
            "watch folder",
            self.watch
                .folders
                .iter()
                .map(|folder| folder.to_string_lossy().into_owned()),
        );
        for (index, folder) in self.watch.folders.iter().enumerate() {
            if folder.as_os_str().is_empty() {
                issues.push(format!("watch.folders[{index}] must not be empty"));
            }
        }
        check_extensions(
            &mut issues,
            "watch.ignore_extensions",
            &self.watch.ignore_extensions,
        );
        validate_naming_template(&self.naming.template, &mut issues);

        if self.projects.is_empty() {
            issues.push("at least one project is required".to_owned());
        }
        if self.categories.is_empty() {
            issues.push("at least one category is required".to_owned());
        }

        let category_ids: BTreeSet<&str> = self
            .categories
            .iter()
            .map(|category| category.id.as_str())
            .collect();
        let project_ids: BTreeSet<&str> = self
            .projects
            .iter()
            .map(|project| project.id.as_str())
            .collect();

        self.validate_projects(&category_ids, &mut issues);
        self.validate_categories(&mut issues);

        if let Some(active_project) = &self.active_project {
            if !project_ids.contains(active_project.as_str()) {
                issues.push(format!(
                    "active_project references unknown project {active_project:?}"
                ));
            }
        }

        self.validate_rules(&project_ids, &category_ids, &mut issues);

        if issues.is_empty() {
            Ok(())
        } else {
            Err(ValidationError { issues })
        }
    }

    fn validate_projects(&self, category_ids: &BTreeSet<&str>, issues: &mut Vec<String>) {
        check_duplicates(
            issues,
            "project id",
            self.projects.iter().map(|project| project.id.clone()),
        );
        for project in &self.projects {
            if !is_valid_id(&project.id) {
                issues.push(format!(
                    "project id {:?} must use lowercase letters, numbers, and single hyphens",
                    project.id
                ));
            }
            if project.name.trim().is_empty() {
                issues.push(format!("project {:?} must have a name", project.id));
            }
            if let Some(slug) = &project.slug {
                if !is_valid_id(slug) {
                    issues.push(format!(
                        "project {:?} slug {:?} must use lowercase letters, numbers, and single hyphens",
                        project.id, slug
                    ));
                }
            }
            if project.root.as_os_str().is_empty() {
                issues.push(format!("project {:?} root must not be empty", project.id));
            }
            check_nonempty_unique(
                issues,
                &format!("project {:?} keywords", project.id),
                &project.keywords,
            );
            for (category_id, folder) in &project.folders {
                if !category_ids.contains(category_id.as_str()) {
                    issues.push(format!(
                        "project {:?} folder override references unknown category {:?}",
                        project.id, category_id
                    ));
                }
                check_relative_folder(
                    issues,
                    &format!(
                        "project {:?} folder override for category {:?}",
                        project.id, category_id
                    ),
                    folder,
                );
            }
        }
    }

    fn validate_categories(&self, issues: &mut Vec<String>) {
        check_duplicates(
            issues,
            "category id",
            self.categories.iter().map(|category| category.id.clone()),
        );
        for category in &self.categories {
            if !is_valid_id(&category.id) {
                issues.push(format!(
                    "category id {:?} must use lowercase letters, numbers, and single hyphens",
                    category.id
                ));
            }
            check_relative_folder(
                issues,
                &format!("category {:?} folder", category.id),
                &category.folder,
            );
            check_extensions(
                issues,
                &format!("category {:?} extensions", category.id),
                &category.extensions,
            );
            check_nonempty_unique(
                issues,
                &format!("category {:?} keywords", category.id),
                &category.keywords,
            );
            check_nonempty_unique(
                issues,
                &format!("category {:?} source_folder_contains", category.id),
                &category.source_folder_contains,
            );
            if category.exact_width == Some(0) {
                issues.push(format!(
                    "category {:?} exact_width must be greater than zero",
                    category.id
                ));
            }
            if category.exact_height == Some(0) {
                issues.push(format!(
                    "category {:?} exact_height must be greater than zero",
                    category.id
                ));
            }
            if category.require_keyword && category.keywords.is_empty() {
                issues.push(format!(
                    "category {:?} requires a keyword but defines no keywords",
                    category.id
                ));
            }
        }
    }

    fn validate_rules(
        &self,
        project_ids: &BTreeSet<&str>,
        category_ids: &BTreeSet<&str>,
        issues: &mut Vec<String>,
    ) {
        check_duplicates(
            issues,
            "rule name",
            self.rules.iter().map(|rule| rule.name.clone()),
        );
        for rule in &self.rules {
            if rule.name.trim().is_empty() {
                issues.push("rule name must not be empty".to_owned());
            }
            if rule.filename_contains.is_empty() && rule.extensions.is_empty() {
                issues.push(format!(
                    "rule {:?} must match by filename_contains, extensions, or both",
                    rule.name
                ));
            }
            check_nonempty_unique(
                issues,
                &format!("rule {:?} filename_contains", rule.name),
                &rule.filename_contains,
            );
            check_extensions(
                issues,
                &format!("rule {:?} extensions", rule.name),
                &rule.extensions,
            );
            if let Some(project) = &rule.project {
                if !project_ids.contains(project.as_str()) {
                    issues.push(format!(
                        "rule {:?} references unknown project {project:?}",
                        rule.name
                    ));
                }
            }
            if let Some(category) = &rule.category {
                if !category_ids.contains(category.as_str()) {
                    issues.push(format!(
                        "rule {:?} references unknown category {category:?}",
                        rule.name
                    ));
                }
            }
            if let Some(folder) = &rule.folder {
                check_relative_folder(issues, &format!("rule {:?} folder", rule.name), folder);
            }
        }
    }
}

/// An error produced while parsing TOML configuration.
#[derive(Debug)]
pub struct ParseError(toml::de::Error);

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid Putaway configuration: {}", self.0)
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// All semantic problems found in a configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    issues: Vec<String>,
}

impl ValidationError {
    /// Returns every validation issue in a stable order.
    #[must_use]
    pub fn issues(&self) -> &[String] {
        &self.issues
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "invalid Putaway configuration:")?;
        for issue in &self.issues {
            writeln!(formatter, "- {issue}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationError {}

fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value.ends_with('-')
        && !value.contains("--")
        && value.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

fn check_duplicates(
    issues: &mut Vec<String>,
    label: &str,
    values: impl IntoIterator<Item = String>,
) {
    let mut seen = BTreeSet::new();
    let mut reported = BTreeSet::new();
    for value in values {
        if !seen.insert(value.clone()) && reported.insert(value.clone()) {
            issues.push(format!("duplicate {label}: {value:?}"));
        }
    }
}

fn check_nonempty_unique(issues: &mut Vec<String>, label: &str, values: &[String]) {
    for value in values {
        if value.trim().is_empty() {
            issues.push(format!("{label} must not contain empty values"));
            break;
        }
    }
    check_duplicates(
        issues,
        &format!("{label} value"),
        values.iter().map(|value| value.to_lowercase()),
    );
}

fn check_extensions(issues: &mut Vec<String>, label: &str, extensions: &[String]) {
    for extension in extensions {
        if extension.is_empty()
            || extension.starts_with('.')
            || extension
                .chars()
                .any(|character| character.is_whitespace() || character == '/' || character == '\\')
        {
            issues.push(format!(
                "{label} contains invalid extension {extension:?}; use values like \"png\", without a leading dot"
            ));
        }
    }
    check_duplicates(
        issues,
        &format!("{label} value"),
        extensions.iter().map(|value| value.to_lowercase()),
    );
}

fn check_relative_folder(issues: &mut Vec<String>, label: &str, folder: &Path) {
    let text = folder.to_string_lossy();
    let has_windows_drive = text.as_bytes().get(1) == Some(&b':');
    let escapes_root = folder.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) || text.split(['/', '\\']).any(|part| part == "..");

    if folder.as_os_str().is_empty() || folder.is_absolute() || has_windows_drive || escapes_root {
        issues.push(format!(
            "{label} must be a non-empty relative folder inside the project root: {}",
            folder.display()
        ));
    }
}

fn validate_naming_template(template: &str, issues: &mut Vec<String>) {
    if template.trim().is_empty() {
        issues.push("naming.template must not be empty".to_owned());
        return;
    }

    let allowed = [
        "date",
        "project",
        "project_slug",
        "category",
        "slug",
        "seq",
        "ext",
    ];
    let mut rest = template;
    let mut variables = Vec::new();
    while let Some(open) = rest.find('{') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            issues.push("naming.template contains an unclosed variable".to_owned());
            return;
        };
        let variable = &after_open[..close];
        if !allowed.contains(&variable) {
            issues.push(format!(
                "naming.template contains unknown variable {{{variable}}}"
            ));
        }
        variables.push(variable);
        rest = &after_open[close + 1..];
    }
    if rest.contains('}') {
        issues.push("naming.template contains an unmatched closing brace".to_owned());
    }
    if !variables.contains(&"slug") {
        issues.push("naming.template must contain {slug}".to_owned());
    }
    if !variables.contains(&"ext") {
        issues.push("naming.template must contain {ext}".to_owned());
    }
}

/// How aggressively Putaway may act on confident classifications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Show or queue decisions without moving files automatically.
    #[default]
    Review,
    /// Move only decisions that pass the planner's confidence checks.
    Auto,
}

/// Inbox folders and file-stability settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// Stable identifier used by rules and the active-project setting.
    pub id: String,
    /// Human-readable project name.
    pub name: String,
    /// Optional short name used in generated filenames.
    #[serde(default)]
    pub slug: Option<String>,
    /// Root folder for the project.
    pub root: PathBuf,
    /// Filename keywords that can override the active project.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Category-to-folder overrides inside this project.
    #[serde(default)]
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    /// Stable identifier used by rules and project folder overrides.
    pub id: String,
    /// Default folder, relative to a project root.
    pub folder: PathBuf,
    /// Higher-priority categories are considered first.
    #[serde(default)]
    pub priority: i32,
    /// File extensions belonging to this category, without leading dots.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Filename keywords that support this category.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Source-folder fragments that support this category.
    #[serde(default)]
    pub source_folder_contains: Vec<String>,
    /// Exact image width required by this category, when set.
    #[serde(default)]
    pub exact_width: Option<u32>,
    /// Exact image height required by this category, when set.
    #[serde(default)]
    pub exact_height: Option<u32>,
    /// Whether a keyword must match in addition to other signals.
    #[serde(default)]
    pub require_keyword: bool,
    /// What Putaway should do when this category wins.
    #[serde(default)]
    pub action: CategoryAction,
}

/// The action attached to a category.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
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
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Human-readable explanation shown in dry-run plans.
    pub name: String,
    /// Higher-priority rules are considered first.
    #[serde(default)]
    pub priority: i32,
    /// Filename fragments that trigger the rule.
    #[serde(default)]
    pub filename_contains: Vec<String>,
    /// File extensions that trigger the rule, without leading dots.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Destination project identifier, when the rule chooses a project.
    #[serde(default, alias = "destination_project")]
    pub project: Option<String>,
    /// Destination category identifier, when the rule chooses a category.
    #[serde(default, alias = "destination_category")]
    pub category: Option<String>,
    /// Destination folder override, relative to the project root.
    #[serde(default, alias = "destination_folder")]
    pub folder: Option<PathBuf>,
    /// What Putaway should do when the rule matches.
    #[serde(default)]
    pub action: RuleAction,
}

/// The action attached to an explicit rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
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
    fn parses_public_example() {
        let config = Config::from_toml_str(include_str!("../examples/creator.toml"))
            .expect("public example should parse");

        assert_eq!(config.version, 1);
        assert_eq!(config.mode, Mode::Review);
        assert_eq!(config.projects.len(), 2);
        assert_eq!(config.categories.len(), 4);
        assert_eq!(config.rules.len(), 1);
        assert_eq!(
            config.active_project().map(|project| project.id.as_str()),
            Some("video-project")
        );
    }

    #[test]
    fn omitted_fields_use_safe_defaults() {
        let config = Config::from_toml_str("").expect("empty configuration should use defaults");

        assert_eq!(config, Config::default());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = Config::from_toml_str("active_projekt = \"video-project\"")
            .expect_err("misspelled fields must not be ignored");

        assert!(error.to_string().contains("active_projekt"));
    }

    #[test]
    fn destination_aliases_are_accepted() {
        let config = Config::from_toml_str(
            r#"
            [[rules]]
            name = "Invoices"
            destination_project = "finance"
            destination_category = "document"
            destination_folder = "receipts"
            "#,
        )
        .expect("destination aliases should parse");

        assert_eq!(config.rules[0].project.as_deref(), Some("finance"));
        assert_eq!(config.rules[0].category.as_deref(), Some("document"));
        assert_eq!(
            config.rules[0].folder.as_deref(),
            Some(std::path::Path::new("receipts"))
        );
    }

    #[test]
    fn public_example_is_valid() {
        let config = Config::from_toml_str(include_str!("../examples/creator.toml"))
            .expect("public example should parse");

        config.validate().expect("public example should validate");
    }

    #[test]
    fn validation_collects_multiple_issues() {
        let config = Config::from_toml_str(
            r#"
            version = 99
            active_project = "missing"

            [watch]
            folders = ["~/Downloads"]

            [naming]
            template = "{unknown}.txt"

            [[projects]]
            id = "Video Project"
            name = ""
            root = "~/Projects/video"

            [projects.folders]
            missing-category = "../outside"

            [[projects]]
            id = "Video Project"
            name = "Duplicate"
            root = "~/Projects/duplicate"

            [[categories]]
            id = "image"
            folder = "/absolute"
            extensions = [".png", "png", "PNG"]

            [[rules]]
            name = "Broken"
            project = "missing"
            category = "missing"
            "#,
        )
        .expect("broken references should still parse");
        let error = config
            .validate()
            .expect_err("broken configuration should not validate");
        let message = error.to_string();

        assert!(error.issues().len() >= 10, "{message}");
        assert!(message.contains("unsupported config version 99"));
        assert!(message.contains("duplicate project id"));
        assert!(message.contains("unknown category"));
        assert!(message.contains("unknown project"));
        assert!(message.contains("naming.template"));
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
