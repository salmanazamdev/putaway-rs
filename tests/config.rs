//! Integration tests for configuration parsing and validation.

use putaway::config::{Config, Mode};

#[test]
fn valid_fixture_parses_and_validates() {
    let config = Config::from_toml_str(include_str!("fixtures/valid.toml"))
        .expect("valid fixture should parse");

    assert_eq!(config.mode, Mode::Review);
    assert_eq!(config.projects.len(), 1);
    assert_eq!(config.categories.len(), 2);
    config.validate().expect("valid fixture should validate");
}

#[test]
fn invalid_fixture_reports_all_broken_references() {
    let config = Config::from_toml_str(include_str!("fixtures/invalid.toml"))
        .expect("invalid fixture should still parse");
    let error = config
        .validate()
        .expect_err("invalid fixture should not validate");
    let message = error.to_string();

    assert!(message.contains("duplicate project id"));
    assert!(message.contains("active_project references unknown project"));
    assert!(message.contains("relative folder inside the project root"));
    assert!(message.contains("invalid extension"));
    assert!(message.contains("references unknown category"));
}

#[test]
fn unknown_field_fixture_is_rejected() {
    let error = Config::from_toml_str(include_str!("fixtures/unknown-field.toml"))
        .expect_err("unknown fields should be rejected");

    assert!(error.to_string().contains("active_projekt"));
}
