//! Persistent user state that changes more often than configuration.
//!
//! The active project lives here instead of being rewritten into the user's
//! TOML file. Switching projects therefore cannot damage comments, ordering,
//! or formatting in the configuration.

use std::env;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::Config;

/// Current state-file format version.
pub const STATE_VERSION: u32 = 1;

/// Persistent Putaway state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppState {
    /// State-file format version.
    pub version: u32,
    /// Project selected with `putaway project use`, when set.
    ///
    /// This overrides `active_project` from the TOML configuration. Clearing
    /// it returns control to the configuration value.
    pub active_project: Option<String>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            active_project: None,
        }
    }
}

/// A state read, write, or validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateError {
    message: String,
}

impl StateError {
    fn new(message: String) -> Self {
        Self { message }
    }
}

impl fmt::Display for StateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for StateError {}

/// Returns the platform-appropriate default state file path.
#[must_use]
pub fn default_state_path() -> PathBuf {
    default_app_data_file("state.json", ".putaway-state.json")
}

/// Returns a file inside Putaway's platform app-data folder.
#[must_use]
pub fn default_app_data_file(file_name: &str, fallback_file_name: &str) -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(app_data) = env::var_os("APPDATA") {
            return PathBuf::from(app_data).join("Putaway").join(file_name);
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support/Putaway")
                .join(file_name);
        }
    } else if let Some(data_home) = env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(data_home).join("putaway").join(file_name);
    } else if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local/share/putaway")
            .join(file_name);
    }

    PathBuf::from(fallback_file_name)
}

/// Loads persistent state. A missing file means default state.
///
/// # Errors
///
/// Returns [`StateError`] when the file cannot be read, is malformed, or uses
/// an unsupported version.
pub fn load_state(path: &Path) -> Result<AppState, StateError> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AppState::default());
        }
        Err(error) => {
            return Err(StateError::new(format!(
                "could not read state {}: {error}",
                path.display()
            )));
        }
    };

    let state: AppState = serde_json::from_str(&contents)
        .map_err(|error| StateError::new(format!("invalid state {}: {error}", path.display())))?;
    if state.version != STATE_VERSION {
        return Err(StateError::new(format!(
            "unsupported state version {} in {}",
            state.version,
            path.display()
        )));
    }
    Ok(state)
}

/// Saves persistent state by writing a temporary file and renaming it.
///
/// # Errors
///
/// Returns [`StateError`] when the state folder or file cannot be written.
pub fn save_state(path: &Path, state: &AppState) -> Result<(), StateError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                StateError::new(format!(
                    "could not create state folder {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }

    let contents = serde_json::to_string_pretty(state)
        .map_err(|error| StateError::new(format!("could not serialize state: {error}")))?;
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
        return Err(StateError::new(format!(
            "could not write state {}: {error}",
            path.display()
        )));
    }

    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        StateError::new(format!(
            "could not replace state {}: {error}",
            path.display()
        ))
    })
}

/// Applies the persisted active-project override to a configuration.
///
/// # Errors
///
/// Returns [`StateError`] when the selected project no longer exists in the
/// configuration. Putaway refuses to guess a replacement.
pub fn apply_state_to_config(config: &mut Config, state: &AppState) -> Result<(), StateError> {
    if let Some(project_id) = &state.active_project {
        if config.project(project_id).is_none() {
            return Err(StateError::new(format!(
                "active project '{project_id}' is not in the configuration; run `putaway project list`, then `putaway project use <id>` or `putaway project clear`"
            )));
        }
        config.active_project = Some(project_id.clone());
    }
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let file_name = path.file_name().map_or_else(
        || "state.json".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!(".{file_name}.tmp-{}-{nanos}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{AppState, apply_state_to_config, load_state, save_state};
    use crate::config::{Category, Config, Project};

    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "putaway-state-{name}-{}-{unique}",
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

    fn config() -> Config {
        Config {
            active_project: Some("first".to_owned()),
            projects: vec![
                Project {
                    id: "first".to_owned(),
                    name: "First".to_owned(),
                    slug: None,
                    root: PathBuf::from("first"),
                    keywords: Vec::new(),
                    folders: std::collections::BTreeMap::new(),
                },
                Project {
                    id: "second".to_owned(),
                    name: "Second".to_owned(),
                    slug: None,
                    root: PathBuf::from("second"),
                    keywords: Vec::new(),
                    folders: std::collections::BTreeMap::new(),
                },
            ],
            categories: vec![Category {
                id: "image".to_owned(),
                folder: PathBuf::from("assets"),
                priority: 0,
                extensions: vec!["png".to_owned()],
                keywords: Vec::new(),
                source_folder_contains: Vec::new(),
                exact_width: None,
                exact_height: None,
                require_keyword: false,
                action: crate::config::CategoryAction::Organize,
            }],
            ..Config::default()
        }
    }

    #[test]
    fn missing_state_is_default_and_saved_state_round_trips() {
        let root = TestFolder::new("round-trip");
        let path = root.0.join("data/state.json");

        assert_eq!(
            load_state(&path).expect("missing state should load"),
            AppState::default()
        );
        let state = AppState {
            active_project: Some("second".to_owned()),
            ..AppState::default()
        };
        save_state(&path, &state).expect("state should save");
        assert_eq!(load_state(&path).expect("state should reload"), state);
    }

    #[test]
    fn state_overrides_config_active_project() {
        let mut config = config();
        let state = AppState {
            active_project: Some("second".to_owned()),
            ..AppState::default()
        };

        apply_state_to_config(&mut config, &state).expect("known project should apply");

        assert_eq!(config.active_project.as_deref(), Some("second"));
    }

    #[test]
    fn stale_state_project_is_an_error_not_a_guess() {
        let mut config = config();
        let state = AppState {
            active_project: Some("removed".to_owned()),
            ..AppState::default()
        };

        let error =
            apply_state_to_config(&mut config, &state).expect_err("removed project should fail");

        assert!(error.to_string().contains("removed"));
        assert_eq!(config.active_project.as_deref(), Some("first"));
    }
}
