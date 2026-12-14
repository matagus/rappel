//! Persisted reader filters and nav context (JSON, XDG_CONFIG_HOME).
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use rappel::transcript::Filters;

fn dir() -> Option<PathBuf> {
    config_dir("rappel")
}

fn legacy_dir() -> Option<PathBuf> {
    config_dir("harness-session-viewer")
}

fn config_dir(app: &str) -> Option<PathBuf> {
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(base).join(app));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join(app))
}

/// /// Copy legacy prefs/nav into new dir once, then remove old files.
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

/// /// Separate from Filters so nav and reader prefs roundtrip independently.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nav {
    pub last_project: Option<String>,
}

impl Nav {
    /// /// Remembered project only if it still exists; pure for testability.
    pub fn restore_target(&self, known_cwds: &[String]) -> Option<String> {
        self.last_project
            .clone()
            .filter(|p| known_cwds.iter().any(|cwd| cwd == p))
    }
}

pub fn load_nav() -> Nav {
    load_json("nav.json")
}

/// Saves the navigation context; failures are silent, like `save`.
pub fn save_nav(nav: &Nav) {
    save_json("nav.json", nav);
}

/// App-level appearance choices, separate from reader filters and nav.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// "system", "light" or "dark"; empty means system.
    pub color_scheme: String,
}

/// The saved appearance, or None when the user never chose one (so the
/// startup path leaves the style manager's current scheme untouched).
pub fn load_appearance() -> Option<Appearance> {
    migrate_legacy();
    let path = dir()?.join("appearance.json");
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Saves the appearance; failures are silent, like `save`.
pub fn save_appearance(appearance: &Appearance) {
    save_json("appearance.json", appearance);
}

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

/// /// Best-effort write; failures are silent.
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
    fn appearance_is_absent_until_chosen_then_roundtrips() {
        // Arrange
        let _guard = env_guard();
        let dir = TempDir::new();
        let _config = EnvVar::set("XDG_CONFIG_HOME", dir.path());

        // Assert: no file means no saved choice (startup keeps the scheme).
        assert!(load_appearance().is_none());

        // Act & Assert: a choice persists.
        save_appearance(&Appearance {
            color_scheme: "dark".to_string(),
        });
        assert_eq!(load_appearance().unwrap().color_scheme, "dark");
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
