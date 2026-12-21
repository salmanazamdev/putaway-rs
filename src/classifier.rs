//! Deterministic file classification with human-readable reasons.
//!
//! The classifier only suggests a project, category, confidence, and action.
//! It never moves files. The planner applies mode, collision, and safety
//! checks before any future executor can act.

use std::path::PathBuf;

use crate::config::{Category, CategoryAction, Config, Rule, RuleAction};
use crate::naming::slugify;
use crate::scanner::ScannedFile;

/// Confidence required before a decision may be organized automatically.
pub const AUTO_THRESHOLD: u8 = 75;
/// Confidence required before a decision is worth showing for review.
pub const REVIEW_THRESHOLD: u8 = 40;
/// Minimum winning margin between competing projects.
pub const MINIMUM_PROJECT_MARGIN: u8 = 20;

/// What the classifier recommends for one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionAction {
    /// Confident enough to organize after planner safety checks.
    Organize,
    /// Show the suggestion to the user before organizing.
    Review,
    /// Leave the file alone because a rule or category says to ignore it.
    Ignore,
    /// Not enough evidence to make a useful suggestion.
    Leave,
}

/// A project score considered during classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScore {
    /// Project identifier.
    pub project_id: String,
    /// Deterministic project score.
    pub score: u8,
    /// Reasons contributing to the score.
    pub reasons: Vec<String>,
}

/// The classifier's complete suggestion for one scanned file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// Suggested project identifier, when one could be chosen.
    pub project_id: Option<String>,
    /// Suggested category identifier, when one could be chosen.
    pub category_id: Option<String>,
    /// Folder override from an explicit rule, relative to the project root.
    pub folder_override: Option<PathBuf>,
    /// Confidence from 0 to 100.
    pub confidence: u8,
    /// Recommended action.
    pub action: DecisionAction,
    /// Human-readable reasons in decision order.
    pub reasons: Vec<String>,
    /// Project scores, strongest first.
    pub project_scores: Vec<ProjectScore>,
}

#[derive(Debug, Clone)]
struct CategoryScore<'a> {
    category: &'a Category,
    score: u8,
    reasons: Vec<String>,
    exact_dimensions_unverified: bool,
}

/// Classifies one scanned file using explicit rules, project keywords, the
/// active project, and category signals.
///
/// The configuration should be validated before classification. Unknown
/// references are treated as missing suggestions rather than causing a panic.
#[must_use]
pub fn classify(config: &Config, file: &ScannedFile) -> Classification {
    let project_scores = score_projects(config, file);
    let category_scores = score_categories(config, file);
    let best_category = category_scores.first();
    let category_ambiguous = category_scores.get(1).is_some_and(|second| {
        best_category
            .is_some_and(|best| best.score >= 25 && best.score.saturating_sub(second.score) <= 10)
    });

    if let Some(rule) = matching_rule(config, file) {
        return classify_with_rule(
            config,
            rule,
            &project_scores,
            best_category,
            category_ambiguous,
        );
    }

    let best_project = project_scores.first().filter(|score| score.score > 0);
    let second_project_score = project_scores.get(1).map_or(0, |score| score.score);
    let project_ambiguous = best_project.is_some_and(|best| {
        second_project_score > 0
            && best.score.saturating_sub(second_project_score) < MINIMUM_PROJECT_MARGIN
    });

    let mut reasons = Vec::new();
    if let Some(project) = best_project {
        reasons.extend(project.reasons.clone());
    } else {
        reasons.push("no project keyword or active project matched".to_owned());
    }
    if let Some(category) = best_category {
        reasons.extend(category.reasons.clone());
    } else {
        reasons.push("no category matched".to_owned());
    }
    if project_ambiguous {
        reasons.push("competing projects are too close to choose safely".to_owned());
    }
    if category_ambiguous {
        reasons.push("competing categories are too close to choose safely".to_owned());
    }

    let confidence = confidence(best_project.map_or(0, |score| score.score), best_category);
    let action = decide_action(
        confidence,
        best_project.is_some(),
        best_category,
        project_ambiguous || category_ambiguous,
        &mut reasons,
    );

    Classification {
        project_id: best_project.map(|score| score.project_id.clone()),
        category_id: best_category.map(|score| score.category.id.clone()),
        folder_override: None,
        confidence,
        action,
        reasons,
        project_scores,
    }
}

fn classify_with_rule(
    config: &Config,
    rule: &Rule,
    project_scores: &[ProjectScore],
    best_category: Option<&CategoryScore<'_>>,
    category_ambiguous: bool,
) -> Classification {
    let mut reasons = vec![format!("explicit rule matched: {}", rule.name)];
    let project_id = rule
        .project
        .clone()
        .filter(|id| config.project(id).is_some())
        .or_else(|| {
            project_scores
                .first()
                .filter(|score| score.score > 0)
                .map(|score| score.project_id.clone())
        });
    let category_id = rule
        .category
        .clone()
        .filter(|id| config.category(id).is_some())
        .or_else(|| best_category.map(|score| score.category.id.clone()));

    if let Some(project) = &project_id {
        reasons.push(format!("rule destination project: {project}"));
    }
    if let Some(category) = &category_id {
        reasons.push(format!("rule destination category: {category}"));
    }
    if category_ambiguous && rule.category.is_none() {
        reasons.push("competing categories are too close to choose safely".to_owned());
    }

    let (confidence, action) = match rule.action {
        RuleAction::Ignore => (100, DecisionAction::Ignore),
        RuleAction::Review => (100, DecisionAction::Review),
        RuleAction::Move
            if project_id.is_some()
                && category_id.is_some()
                && !(category_ambiguous && rule.category.is_none()) =>
        {
            (100, DecisionAction::Organize)
        }
        RuleAction::Move => {
            reasons.push("explicit rule does not fully choose a destination".to_owned());
            (70, DecisionAction::Review)
        }
    };

    Classification {
        project_id,
        category_id,
        folder_override: rule.folder.clone(),
        confidence,
        action,
        reasons,
        project_scores: project_scores.to_vec(),
    }
}

fn decide_action(
    confidence: u8,
    has_project: bool,
    best_category: Option<&CategoryScore<'_>>,
    ambiguous: bool,
    reasons: &mut Vec<String>,
) -> DecisionAction {
    if let Some(category) = best_category {
        match category.category.action {
            CategoryAction::Ignore => {
                reasons.push(format!(
                    "category {} is configured to ignore files",
                    category.category.id
                ));
                return DecisionAction::Ignore;
            }
            CategoryAction::Review => {
                reasons.push(format!(
                    "category {} always requires review",
                    category.category.id
                ));
                return DecisionAction::Review;
            }
            CategoryAction::Organize => {}
        }
        if category.exact_dimensions_unverified {
            reasons.push(
                "exact image dimensions are configured but scanner metadata cannot verify them yet"
                    .to_owned(),
            );
            return DecisionAction::Review;
        }
    }

    if !has_project || best_category.is_none() {
        return if confidence >= REVIEW_THRESHOLD {
            DecisionAction::Review
        } else {
            DecisionAction::Leave
        };
    }
    if ambiguous {
        return DecisionAction::Review;
    }
    if confidence >= AUTO_THRESHOLD {
        DecisionAction::Organize
    } else if confidence >= REVIEW_THRESHOLD {
        DecisionAction::Review
    } else {
        DecisionAction::Leave
    }
}

fn confidence(project_score: u8, best_category: Option<&CategoryScore<'_>>) -> u8 {
    let category_score = best_category.map_or(0, |score| score.score);
    project_score.saturating_add(category_score).min(100)
}

fn matching_rule<'a>(config: &'a Config, file: &ScannedFile) -> Option<&'a Rule> {
    let mut rules: Vec<&Rule> = config
        .rules
        .iter()
        .filter(|rule| rule_matches(rule, file))
        .collect();
    rules.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.name.cmp(&right.name))
    });
    rules.into_iter().next()
}

fn rule_matches(rule: &Rule, file: &ScannedFile) -> bool {
    let filename_matches = rule.filename_contains.is_empty()
        || rule
            .filename_contains
            .iter()
            .any(|needle| normalized_contains(&file.stem, needle));
    let extension_matches = rule.extensions.is_empty()
        || file.extension.as_ref().is_some_and(|extension| {
            rule.extensions
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(extension))
        });

    filename_matches && extension_matches
}

fn score_projects(config: &Config, file: &ScannedFile) -> Vec<ProjectScore> {
    let mut scores: Vec<ProjectScore> = config
        .projects
        .iter()
        .map(|project| {
            let mut score = 0_u8;
            let mut reasons = Vec::new();
            let matched_keywords: Vec<&String> = project
                .keywords
                .iter()
                .filter(|keyword| normalized_contains(&file.stem, keyword))
                .collect();

            if !matched_keywords.is_empty() {
                score = score.saturating_add(60);
                if matched_keywords.len() > 1 {
                    score = score.saturating_add(10);
                }
                reasons.push(format!(
                    "project {} keyword matched: {}",
                    project.id,
                    matched_keywords
                        .iter()
                        .map(|keyword| keyword.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if config.active_project.as_deref() == Some(project.id.as_str()) {
                score = score.saturating_add(50);
                reasons.push(format!("{} is the active project", project.id));
            }

            ProjectScore {
                project_id: project.id.clone(),
                score: score.min(100),
                reasons,
            }
        })
        .collect();

    scores.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.project_id.cmp(&right.project_id))
    });
    scores
}

fn score_categories<'a>(config: &'a Config, file: &ScannedFile) -> Vec<CategoryScore<'a>> {
    let mut scores: Vec<CategoryScore<'a>> = config
        .categories
        .iter()
        .filter_map(|category| score_category(category, file))
        .collect();

    scores.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| right.category.priority.cmp(&left.category.priority))
            .then_with(|| left.category.id.cmp(&right.category.id))
    });
    scores
}

fn score_category<'a>(category: &'a Category, file: &ScannedFile) -> Option<CategoryScore<'a>> {
    let extension_matches = file.extension.as_ref().is_some_and(|extension| {
        category
            .extensions
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(extension))
    });
    if !category.extensions.is_empty() && !extension_matches {
        return None;
    }

    let matched_keywords: Vec<&String> = category
        .keywords
        .iter()
        .filter(|keyword| normalized_contains(&file.stem, keyword))
        .collect();
    if category.require_keyword && matched_keywords.is_empty() {
        return None;
    }

    let source = file.source_folder.to_string_lossy();
    let source_matches = category
        .source_folder_contains
        .iter()
        .any(|needle| normalized_contains(&source, needle));

    let mut score = 0_u8;
    let mut reasons = Vec::new();
    if extension_matches {
        score = score.saturating_add(25);
        reasons.push(format!(
            "category {} extension matched: {}",
            category.id,
            file.extension.as_deref().unwrap_or_default()
        ));
    }
    if !matched_keywords.is_empty() {
        score = score.saturating_add(35);
        if matched_keywords.len() > 1 {
            score = score.saturating_add(10);
        }
        reasons.push(format!(
            "category {} keyword matched: {}",
            category.id,
            matched_keywords
                .iter()
                .map(|keyword| keyword.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if source_matches {
        score = score.saturating_add(15);
        reasons.push(format!("category {} source folder matched", category.id));
    }

    if score == 0 {
        return None;
    }

    Some(CategoryScore {
        category,
        score: score.min(100),
        reasons,
        exact_dimensions_unverified: category.exact_width.is_some()
            || category.exact_height.is_some(),
    })
}

fn normalized_contains(haystack: &str, needle: &str) -> bool {
    let needle = slugify(needle);
    !needle.is_empty() && slugify(haystack).contains(&needle)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{DecisionAction, classify};
    use crate::config::Config;
    use crate::scanner::ScannedFile;

    fn config() -> Config {
        Config::from_toml_str(
            r#"
            version = 1
            mode = "auto"
            active_project = "video-project"

            [watch]
            folders = ["~/Downloads", "~/Pictures/Screenshots"]

            [[projects]]
            id = "video-project"
            name = "Video Project"
            root = "~/Projects/video"
            keywords = ["video-project", "thumbnail"]

            [[projects]]
            id = "personal-finance"
            name = "Personal Finance"
            root = "~/Documents/finance"
            keywords = ["invoice", "receipt"]

            [[categories]]
            id = "screenshot"
            folder = "evidence"
            priority = 900
            extensions = ["png"]
            source_folder_contains = ["screenshots"]

            [[categories]]
            id = "image"
            folder = "assets"
            priority = 500
            extensions = ["png", "jpg"]

            [[categories]]
            id = "document"
            folder = "documents"
            priority = 400
            extensions = ["pdf"]

            [[categories]]
            id = "installer"
            folder = "review"
            priority = 1000
            extensions = ["exe", "msi"]
            action = "review"

            [[rules]]
            name = "Invoices belong to finance"
            priority = 1000
            filename_contains = ["invoice"]
            project = "personal-finance"
            category = "document"
            "#,
        )
        .expect("test config should parse")
    }

    fn file(stem: &str, extension: &str, source_folder: &str) -> ScannedFile {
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
    fn active_project_routes_generic_screenshot() {
        let result = classify(
            &config(),
            &file(
                "Screenshot_20261221",
                "png",
                "/home/example/Pictures/Screenshots",
            ),
        );

        assert_eq!(result.project_id.as_deref(), Some("video-project"));
        assert_eq!(result.category_id.as_deref(), Some("screenshot"));
        assert_eq!(result.action, DecisionAction::Organize);
        assert!(result.confidence >= 75);
        assert!(
            result
                .reasons
                .iter()
                .any(|reason| reason.contains("active project"))
        );
    }

    #[test]
    fn explicit_rule_beats_active_project() {
        let result = classify(
            &config(),
            &file("Invoice December", "pdf", "/home/example/Downloads"),
        );

        assert_eq!(result.project_id.as_deref(), Some("personal-finance"));
        assert_eq!(result.category_id.as_deref(), Some("document"));
        assert_eq!(result.confidence, 100);
        assert_eq!(result.action, DecisionAction::Organize);
    }

    #[test]
    fn installer_category_requires_review() {
        let result = classify(&config(), &file("setup", "exe", "/home/example/Downloads"));

        assert_eq!(result.category_id.as_deref(), Some("installer"));
        assert_eq!(result.action, DecisionAction::Review);
    }

    #[test]
    fn unknown_type_in_active_project_requires_review() {
        let result = classify(
            &config(),
            &file("mystery", "bin", "/home/example/Downloads"),
        );

        assert_eq!(result.project_id.as_deref(), Some("video-project"));
        assert_eq!(result.category_id, None);
        assert_eq!(result.action, DecisionAction::Review);
    }
}
