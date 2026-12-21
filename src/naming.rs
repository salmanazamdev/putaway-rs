//! Deterministic destination naming.
//!
//! Naming never invents a description that was not present in the original
//! filename. Generic names receive a stable fallback such as `screenshot` or
//! `download`, and the planner adds sequence numbers when needed.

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
    use super::{descriptive_slug, slugify};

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

    #[test]
    fn descriptive_slug_uses_fallback_for_empty_names() {
        assert_eq!(descriptive_slug("Untitled", "document"), "document");
        assert_eq!(descriptive_slug("!!!", "image asset"), "image-asset");
        assert_eq!(descriptive_slug("!!!", ""), "file");
    }
}
