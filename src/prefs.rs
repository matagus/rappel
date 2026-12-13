//! Reader preferences that survive restarts: which parts of the transcript
//! are shown. Stored as JSON next to the app's other config, honouring
//! XDG_CONFIG_HOME the way GTK apps do.
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What the transcript shows. Tools and thinking start folded away; prompts
/// and narration are the conversation, so they start visible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub prompts: bool,
    pub narration: bool,
    pub tools: bool,
    pub thinking: bool,
    /// Only show runs that contain a failed call.
    pub errors_only: bool,
    /// Tool names to hide entirely (empty = show every tool).
    pub hidden_tools: Vec<String>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            prompts: true,
            narration: true,
            tools: false,
            thinking: false,
            errors_only: false,
            hidden_tools: Vec::new(),
        }
    }
}

/// Where the preferences live: `$XDG_CONFIG_HOME/rappel`,
/// falling back to `~/.config/rappel`.
fn dir() -> Option<PathBuf> {
    config_dir("rappel")
}

/// The pre-rename config dir (`harness-session-viewer`), used only to
/// migrate existing prefs/nav files into `dir()` once.
fn legacy_dir() -> Option<PathBuf> {
    config_dir("harness-session-viewer")
}

/// One app's config directory under `$XDG_CONFIG_HOME`, falling back to
/// `~/.config`. `None` when neither variable is set.
fn config_dir(app: &str) -> Option<PathBuf> {
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(base).join(app));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join(app))
}

/// One-time migration from the old app name: copy `prefs.json` and
/// `nav.json` over when the new file does not exist yet, then remove
/// the legacy files. Best-effort, like every other prefs operation.
fn migrate_legacy() {
    let (Some(old), Some(new)) = (legacy_dir(), dir()) else {
        return;
    };
    if !old.is_dir() {
        return;
    }
    for name in ["prefs.json", "nav.json"] {
        let from = old.join(name);
        let to = new.join(name);
        if from.is_file() && !to.exists() {
            let _ = fs::create_dir_all(&new);
            if fs::copy(&from, &to).is_err() {
                continue;
            }
        }
        if from.is_file() && to.is_file() {
            let _ = fs::remove_file(&from);
        }
    }
    let _ = fs::remove_dir(&old); // only succeeds when empty
}

/// Reads the saved filters, or the defaults when nothing is saved yet.
pub fn load() -> Filters {
    load_json("prefs.json")
}

/// Saves the filters; failures are silent — preferences are best-effort.
pub fn save(filters: &Filters) {
    save_json("prefs.json", filters);
}

/// Where the drill-down navigation left off: the project whose sessions
/// were open last. Kept apart from `Filters` so reader prefs and nav
/// context roundtrip independently.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nav {
    pub last_project: Option<String>,
}

impl Nav {
    /// The project to reopen at startup: the remembered one only when
    /// it still exists among the store's session cwds. `None` means
    /// "fall back to the Projects view". Pure so the decision is
    /// unit-testable without GTK.
    pub fn restore_target(&self, known_cwds: &[String]) -> Option<String> {
        self.last_project
            .clone()
            .filter(|p| known_cwds.iter().any(|cwd| cwd == p))
    }
}

/// Reads the saved navigation context, or the default when nothing is
/// saved yet.
pub fn load_nav() -> Nav {
    load_json("nav.json")
}

/// Saves the navigation context; failures are silent, like `save`.
pub fn save_nav(nav: &Nav) {
    save_json("nav.json", nav);
}

/// Migrates legacy files, then reads `name` from the config dir. Missing
/// or corrupt files fall back to the type's defaults.
fn load_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    migrate_legacy();
    let Some(path) = dir().map(|d| d.join(name)) else {
        return T::default();
    };
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes `value` as pretty JSON to `name` in the config dir. Failures
/// are silent — preferences are best-effort.
fn save_json<T: serde::Serialize>(name: &str, value: &T) {
    let Some(dir) = dir() else { return };
    // Serialising plain data cannot fail; the write below is best-effort.
    let json = serde_json::to_string_pretty(value).expect("prefs serialise");
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join(name), json);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    #[test]
    fn defaults_hide_the_noisy_parts() {
        // Arrange & Act
        let f = Filters::default();

        // Assert
        assert!(f.prompts && f.narration);
        assert!(!f.tools && !f.thinking);
    }

    #[test]
    fn partial_files_fill_in_the_defaults() {
        // Arrange
        let json = "{\"tools\":true}";

        // Act
        let f: Filters = serde_json::from_str(json).unwrap();

        // Assert
        assert!(f.tools);
        assert!(f.prompts); // untouched keys keep their defaults
        assert!(!f.thinking);
    }

    #[test]
    fn save_then_load_roundtrips_every_field() {
        // Arrange
        let dir = TempDir::new();
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", dir.path());
        let f = Filters {
            prompts: false,
            narration: false,
            tools: true,
            thinking: true,
            errors_only: true,
            hidden_tools: vec!["bash".into(), "read".into()],
        };

        // Act
        save(&f);
        let back = load();

        // Assert
        assert!(dir.path().join("rappel/prefs.json").exists());
        assert_eq!(back, f);
    }

    #[test]
    fn missing_or_corrupt_files_fall_back_to_defaults() {
        // Arrange: nothing saved yet.
        let dir = TempDir::new();
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", dir.path());

        // Act
        let fresh = load();

        // Assert
        assert!(!fresh.tools);

        // Arrange: corrupt JSON on disk.
        dir.write("rappel/prefs.json", "{not json");

        // Act
        let corrupt = load();

        // Assert: defaults, not a panic.
        assert!(corrupt.prompts && !corrupt.tools);
    }

    #[test]
    fn legacy_config_files_migrate_to_the_new_name_once() {
        // Arrange: only the pre-rename dir exists, with both files.
        let dir = TempDir::new();
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", dir.path());
        dir.write("harness-session-viewer/prefs.json", "{\"tools\":true}");
        dir.write(
            "harness-session-viewer/nav.json",
            "{\"last_project\":\"/work/api\"}",
        );

        // Act
        let f = load();
        let nav = load_nav();

        // Assert: values carried over into the new dir.
        assert!(f.tools);
        assert_eq!(nav.last_project.as_deref(), Some("/work/api"));
        assert!(dir.path().join("rappel/prefs.json").exists());
        assert!(dir.path().join("rappel/nav.json").exists());
        // Legacy dir is gone; a second load still works.
        assert!(!dir.path().join("harness-session-viewer").exists());
        assert!(load().tools);
    }

    #[test]
    fn migration_never_overwrites_existing_new_files() {
        // Arrange: both dirs exist; the new file wins.
        let dir = TempDir::new();
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", dir.path());
        dir.write("harness-session-viewer/prefs.json", "{\"tools\":true}");
        dir.write("rappel/prefs.json", "{\"thinking\":true}");

        // Act
        let f = load();

        // Assert: new value kept, legacy file cleaned up.
        assert!(f.thinking && !f.tools);
        assert!(
            !dir.path()
                .join("harness-session-viewer/prefs.json")
                .exists()
        );
    }

    #[test]
    fn restore_target_opens_the_remembered_project_when_it_still_exists() {
        let nav = Nav {
            last_project: Some("/work/api".into()),
        };
        let known = vec!["/work".to_string(), "/work/api".to_string()];
        assert_eq!(nav.restore_target(&known), Some("/work/api".into()));
    }

    #[test]
    fn restore_target_falls_back_when_the_project_is_gone() {
        let nav = Nav {
            last_project: Some("/gone".into()),
        };
        let known = vec!["/work".to_string()];
        assert_eq!(nav.restore_target(&known), None);
    }

    #[test]
    fn restore_target_falls_back_without_a_memory_or_store() {
        assert_eq!(Nav::default().restore_target(&["/work".into()]), None);
        let nav = Nav {
            last_project: Some("/work".into()),
        };
        assert_eq!(nav.restore_target(&[]), None);
    }

    #[test]
    fn restore_target_requires_an_exact_cwd_match() {
        let nav = Nav {
            last_project: Some("/work/api".into()),
        };
        // Prefixes and parents are not the same project.
        let known = vec!["/work".to_string(), "/work/api-v2".to_string()];
        assert_eq!(nav.restore_target(&known), None);
    }

    #[test]
    fn nav_roundtrips_and_defaults_when_missing_or_corrupt() {
        // Arrange: an isolated config dir, nothing saved yet.
        let dir = TempDir::new();
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", dir.path());

        // Act & Assert: missing file means no remembered project.
        assert_eq!(load_nav(), Nav::default());
        assert_eq!(load_nav().last_project, None);

        // Act: save then load roundtrips the project.
        let nav = Nav {
            last_project: Some("/Users/me/code/app".into()),
        };
        save_nav(&nav);

        // Assert
        assert!(dir.path().join("rappel/nav.json").exists());
        assert_eq!(load_nav(), nav);

        // Arrange: corrupt JSON on disk.
        dir.write("rappel/nav.json", "{not json");

        // Act & Assert: defaults, not a panic.
        assert_eq!(load_nav(), Nav::default());

        // Act & Assert: clearing the project roundtrips too.
        save_nav(&Nav::default());
        assert_eq!(load_nav().last_project, None);
    }

    #[test]
    fn config_dir_honours_xdg_then_home_then_nothing() {
        // Arrange: XDG set wins.
        let _lock = env_guard();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", "/xdg-base");

        // Act
        let xdg_dir = dir();

        // Assert
        assert_eq!(xdg_dir, Some(PathBuf::from("/xdg-base/rappel")));

        // Arrange: no XDG, HOME fallback.
        let _xdg = EnvVar::unset("XDG_CONFIG_HOME");
        let _home = EnvVar::set("HOME", "/home/me");

        // Act
        let home_dir = dir();

        // Assert
        assert_eq!(home_dir, Some(PathBuf::from("/home/me/.config/rappel")));

        // Arrange: neither variable set.
        let _home = EnvVar::unset("HOME");

        // Act: without a config dir, load defaults and save is a silent no-op.
        let no_dir = dir();
        let defaults = load();
        save(&Filters::default());
        let nav_defaults = load_nav();
        save_nav(&Nav::default());

        // Assert
        assert_eq!(no_dir, None);
        assert!(!defaults.tools);
        assert_eq!(nav_defaults, Nav::default());
    }
}
