//! Deterministic destination naming.
//!
//! Naming never invents a description that was not present in the original
//! filename. Generic names receive a stable fallback such as `screenshot` or
//! `download`, and the planner adds sequence numbers when needed.

use std::fmt;

use crate::config::NamingConfig;

/// Converts text into a lowercase, hyphen-separated slug.
///
/// Unicode letters and numbers are preserved. Every run of other characters
/// becomes one hyphen, and leading or trailing hyphens are removed.
#[must_use]
pub fn slugify(input: &str) -> String {
    let mut slug = String::with_capacity(input.len());
    let mut pending_separator = false;

    for character in input.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            if pending_separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character);
            pending_separator = false;
        } else {
            pending_separator = true;
        }
    }

    slug
}

/// Builds a descriptive slug from an original file stem.
///
/// Browser duplicate suffixes such as `(1)` and screenshot/download
/// timestamps are removed. Meaningful words are preserved in order. When no
/// meaningful description remains, `fallback` is slugified and returned.
#[must_use]
pub fn descriptive_slug(file_stem: &str, fallback: &str) -> String {
    let without_duplicate = strip_duplicate_suffix(file_stem);
    let slug = slugify(without_duplicate);
    let mut parts: Vec<&str> = slug.split('-').filter(|part| !part.is_empty()).collect();

    let generic_prefix = if parts.first() == Some(&"screenshot") {
        Some("screenshot")
    } else if parts.first() == Some(&"download") {
        Some("download")
    } else {
        None
    };

    if let Some(prefix) = generic_prefix {
        parts.remove(0);
        if parts.iter().all(|part| is_timestamp_part(part)) {
            return prefix.to_owned();
        }
        parts = remove_date_parts(&parts);
    }

    let slug = parts.join("-");
    if slug.is_empty() || matches!(slug.as_str(), "untitled" | "file") {
        let fallback_slug = slugify(fallback);
        if fallback_slug.is_empty() {
            "file".to_owned()
        } else {
            fallback_slug
        }
    } else {
        slug
    }
}

/// Values available to a naming template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingContext {
    /// Date text, normally `YYYY-MM-DD`.
    pub date: String,
    /// Project identifier or name.
    pub project: String,
    /// Short project slug.
    pub project_slug: String,
    /// Category identifier.
    pub category: String,
    /// Descriptive filename slug.
    pub slug: String,
    /// Sequence number for generic or colliding names.
    pub sequence: Option<u32>,
    /// File extension without a leading dot.
    pub extension: String,
}

/// An error produced while rendering a naming template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamingError {
    /// Template contains a variable Putaway does not support.
    UnknownVariable(String),
    /// Template contains `{` without a matching `}`.
    UnclosedVariable,
    /// Template contains `{seq}` but no sequence number was supplied.
    MissingSequence,
    /// Rendering produced no usable filename.
    EmptyResult,
}

impl fmt::Display for NamingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownVariable(variable) => {
                write!(formatter, "unknown naming variable {{{variable}}}")
            }
            Self::UnclosedVariable => write!(formatter, "naming template has an unclosed variable"),
            Self::MissingSequence => {
                write!(formatter, "naming template requires a sequence number")
            }
            Self::EmptyResult => write!(formatter, "naming template produced an empty filename"),
        }
    }
}

impl std::error::Error for NamingError {}

/// Renders a destination filename from the configured naming template.
///
/// # Errors
///
/// Returns [`NamingError`] for unknown or unclosed variables, a missing
/// sequence number, or an empty rendered filename.
pub fn destination_file_name(
    naming: &NamingConfig,
    context: &NamingContext,
) -> Result<String, NamingError> {
    render_template(&naming.template, context, naming.lowercase)
}

/// Renders a naming template with explicit values.
///
/// Supported variables are `{date}`, `{project}`, `{project_slug}`,
/// `{category}`, `{slug}`, `{seq}`, and `{ext}`. Sequence numbers are padded
/// to three digits. Characters that are invalid in Windows filenames are
/// replaced with hyphens.
///
/// # Errors
///
/// Returns [`NamingError`] for unknown or unclosed variables, a missing
/// sequence number, or an empty rendered filename.
pub fn render_template(
    template: &str,
    context: &NamingContext,
    lowercase: bool,
) -> Result<String, NamingError> {
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        rendered.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            return Err(NamingError::UnclosedVariable);
        };
        let variable = &after_open[..close];
        let value = match variable {
            "date" => context.date.clone(),
            "project" => slugify(&context.project),
            "project_slug" => slugify(&context.project_slug),
            "category" => slugify(&context.category),
            "slug" => slugify(&context.slug),
            "seq" => context
                .sequence
                .map(|sequence| format!("{sequence:03}"))
                .ok_or(NamingError::MissingSequence)?,
            "ext" => context.extension.trim_start_matches('.').to_lowercase(),
            _ => return Err(NamingError::UnknownVariable(variable.to_owned())),
        };
        rendered.push_str(&value);
        rest = &after_open[close + 1..];
    }
    rendered.push_str(rest);

    let mut filename = sanitize_filename(&rendered);
    if lowercase {
        filename = filename.to_lowercase();
    }
    if filename.is_empty() {
        Err(NamingError::EmptyResult)
    } else {
        Ok(filename)
    }
}

/// Returns a numbered collision name such as `report-02.pdf`.
///
/// Numbers below two return the original filename unchanged. The planner is
/// responsible for checking whether the numbered name is actually free.
#[must_use]
pub fn numbered_file_name(file_name: &str, number: u32) -> String {
    if number < 2 {
        return file_name.to_owned();
    }

    let path = std::path::Path::new(file_name);
    let stem = path
        .file_stem()
        .map_or(file_name, |stem| stem.to_str().unwrap_or(file_name));
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if !extension.is_empty() => {
            format!("{stem}-{number:02}.{extension}")
        }
        _ => format!("{file_name}-{number:02}"),
    }
}

fn sanitize_filename(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '-'
            } else {
                character
            }
        })
        .collect();

    sanitized
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches(['.', ' '])
        .to_owned()
}

fn strip_duplicate_suffix(mut value: &str) -> &str {
    loop {
        let trimmed = value.trim_end();
        let Some(open) = trimmed.rfind('(') else {
            return trimmed;
        };
        if !trimmed.ends_with(')') {
            return trimmed;
        }
        let inside = &trimmed[open + 1..trimmed.len() - 1];
        if inside.is_empty() || !inside.chars().all(|character| character.is_ascii_digit()) {
            return trimmed;
        }
        value = &trimmed[..open];
    }
}

fn is_timestamp_part(part: &str) -> bool {
    matches!(part, "at" | "am" | "pm") || part.chars().all(|character| character.is_ascii_digit())
}

fn remove_date_parts<'a>(parts: &[&'a str]) -> Vec<&'a str> {
    let mut cleaned = Vec::with_capacity(parts.len());
    let mut index = 0;

    while index < parts.len() {
        if is_compact_date(parts[index]) || is_compact_time(parts[index]) {
            index += 1;
            continue;
        }
        if index + 2 < parts.len()
            && is_date_triple(parts[index], parts[index + 1], parts[index + 2])
        {
            index += 3;
            continue;
        }
        cleaned.push(parts[index]);
        index += 1;
    }

    cleaned
}

fn is_compact_date(part: &str) -> bool {
    part.len() == 8
        && part.chars().all(|character| character.is_ascii_digit())
        && part.starts_with("20")
}

fn is_compact_time(part: &str) -> bool {
    part.len() == 6 && part.chars().all(|character| character.is_ascii_digit())
}

fn is_date_triple(first: &str, second: &str, third: &str) -> bool {
    let year_first =
        first.len() == 4 && first.starts_with("20") && second.len() <= 2 && third.len() <= 2;
    let year_last =
        first.len() <= 2 && second.len() <= 2 && third.len() == 4 && third.starts_with("20");

    (year_first || year_last)
        && [first, second, third]
            .iter()
            .all(|part| part.chars().all(|character| character.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::{
        NamingContext, NamingError, descriptive_slug, numbered_file_name, render_template, slugify,
    };

    #[test]
    fn slugify_is_deterministic() {
        assert_eq!(
            slugify("  FotMob Ratings (Final)  "),
            "fotmob-ratings-final"
        );
        assert_eq!(slugify("Essa__Voiceover--V2"), "essa-voiceover-v2");
        assert_eq!(slugify("Café Thumbnail"), "café-thumbnail");
        assert_eq!(slugify("!!!"), "");
    }

    #[test]
    fn descriptive_slug_preserves_meaningful_words() {
        assert_eq!(
            descriptive_slug("FotMob Ratings (1)", "screenshot"),
            "fotmob-ratings"
        );
        assert_eq!(
            descriptive_slug("Essa Voiceover_final", "audio"),
            "essa-voiceover-final"
        );
        assert_eq!(descriptive_slug("IMG_1234", "image"), "img-1234");
        assert_eq!(
            descriptive_slug("World Cup 2026 Final", "video"),
            "world-cup-2026-final"
        );
    }

    #[test]
    fn descriptive_slug_removes_generic_timestamps() {
        assert_eq!(
            descriptive_slug("Screenshot 2026-12-21 at 8.15.00 PM", "image"),
            "screenshot"
        );
        assert_eq!(
            descriptive_slug("Screenshot_20261221_201500", "image"),
            "screenshot"
        );
        assert_eq!(
            descriptive_slug("Screenshot FotMob Ratings 2026-12-21", "image"),
            "fotmob-ratings"
        );
        assert_eq!(descriptive_slug("Download 20261221", "file"), "download");
    }

    fn context() -> NamingContext {
        NamingContext {
            date: "2026-12-21".to_owned(),
            project: "Video Project".to_owned(),
            project_slug: "video".to_owned(),
            category: "screenshot".to_owned(),
            slug: "fotmob-ratings".to_owned(),
            sequence: Some(7),
            extension: "JPG".to_owned(),
        }
    }

    #[test]
    fn renders_default_template() {
        assert_eq!(
            render_template("{date}_{project_slug}_{slug}.{ext}", &context(), true)
                .expect("template should render"),
            "2026-12-21_video_fotmob-ratings.jpg"
        );
        assert_eq!(
            render_template("{category}-{slug}-{seq}.{ext}", &context(), true)
                .expect("sequence template should render"),
            "screenshot-fotmob-ratings-007.jpg"
        );
    }

    #[test]
    fn template_errors_are_explicit() {
        assert_eq!(
            render_template("{unknown}.{ext}", &context(), true),
            Err(NamingError::UnknownVariable("unknown".to_owned()))
        );
        assert_eq!(
            render_template("{slug", &context(), true),
            Err(NamingError::UnclosedVariable)
        );

        let mut without_sequence = context();
        without_sequence.sequence = None;
        assert_eq!(
            render_template("{slug}-{seq}.{ext}", &without_sequence, true),
            Err(NamingError::MissingSequence)
        );
    }

    #[test]
    fn numbered_names_handle_collisions() {
        assert_eq!(numbered_file_name("report.pdf", 1), "report.pdf");
        assert_eq!(numbered_file_name("report.pdf", 2), "report-02.pdf");
        assert_eq!(
            numbered_file_name("archive.tar.gz", 12),
            "archive.tar-12.gz"
        );
        assert_eq!(numbered_file_name("README", 3), "README-03");
    }

    #[test]
    fn descriptive_slug_uses_fallback_for_empty_names() {
        assert_eq!(descriptive_slug("Untitled", "document"), "document");
        assert_eq!(descriptive_slug("!!!", "image asset"), "image-asset");
        assert_eq!(descriptive_slug("!!!", ""), "file");
    }
}
