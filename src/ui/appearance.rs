//! macOS accessibility prefs (Reduce motion, Increase contrast): GTK's
//! macOS backend doesn't read universal-access, so we query and watch
//! them ourselves. Light/dark is handled by libadwaita.

use gtk4::prelude::*;
use libadwaita as adw;

/// The accessibility preferences that change how the UI behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Accessibility {
    /// macOS "Reduce motion": animated transitions must be disabled.
    pub reduce_motion: bool,
    /// macOS "Increase contrast": stronger borders and dimmed text.
    pub increase_contrast: bool,
}

/// /// macOS-only; other platforms use libadwaita defaults.
pub fn query() -> Accessibility {
    Accessibility {
        reduce_motion: read_bool("reduceMotion"),
        increase_contrast: read_bool("increaseContrast"),
    }
}

fn read_bool(key: &str) -> bool {
    cfg!(target_os = "macos") && macos::universal_access(key)
}

/// /// Reduce motion → gtk-enable-animations; contrast → .high-contrast CSS class.
pub fn apply(window: &impl IsA<gtk4::Widget>, prefs: Accessibility) {
    let settings = gtk4::Settings::for_display(&window.display());
    settings.set_gtk_enable_animations(!prefs.reduce_motion);
    apply_contrast(window, prefs.increase_contrast);
}

fn apply_contrast(window: &impl IsA<gtk4::Widget>, increase_contrast: bool) {
    if increase_contrast {
        window.add_css_class("high-contrast");
    } else {
        window.remove_css_class("high-contrast");
    }
}

/// /// Apply now, then watch KVO (macOS) and GtkSettings notify for live changes.
pub fn follow(window: &impl IsA<gtk4::Widget>) {
    apply(window, query());
    #[cfg(target_os = "macos")]
    macos::observe(window);
    let settings = gtk4::Settings::for_display(&window.display());
    let weak = window.as_ref().downgrade();
    settings.connect_gtk_enable_animations_notify(move |settings| {
        let Some(window) = weak.upgrade() else { return };
        let mut prefs = query();
        // Off-OS sources (portal, tests) speak through GtkSettings itself.
        prefs.reduce_motion |= !settings.is_gtk_enable_animations();
        // // Only write when disagreeing: unconditional set re-emits notify forever.
        if settings.is_gtk_enable_animations() == prefs.reduce_motion {
            settings.set_gtk_enable_animations(!prefs.reduce_motion);
        }
        apply_contrast(&window, prefs.increase_contrast);
    });
}

/// macOS names the system font ".AppleSystemUIFont", and the leading dot
/// is invalid unquoted in CSS: expanding --document-font-family for the
/// .document style class then logs theme parser errors. The style
/// manager's font property is read-only, so override the CSS variable
/// with a quoted family (same font, parseable CSS) when needed.
pub fn document_font_css() -> Option<String> {
    let name = adw::StyleManager::default()
        .document_font_name()
        .to_string();
    document_font_override(&name)
}

fn document_font_override(name: &str) -> Option<String> {
    let (family, _size) = name.rsplit_once(' ')?;
    family
        .starts_with('.')
        .then(|| format!(":root {{ --document-font-family: \"{family}\"; }}"))
}

mod macos {
    use std::process::Command;

    /// /// Missing keys or failures read as off (best-effort).
    pub fn universal_access(key: &str) -> bool {
        parse_bool(defaults_read(key).as_deref())
    }

    /// The raw `defaults` output, or None when the key/domain is missing.
    fn defaults_read(key: &str) -> Option<String> {
        let out = Command::new("defaults")
            .args(["read", "com.apple.universalaccess", key])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub(super) fn parse_bool(value: Option<&str>) -> bool {
        matches!(value, Some("1" | "true"))
    }

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn rappel_observe_accessibility(
            callback: extern "C" fn(*mut std::ffi::c_void),
            data: *mut std::ffi::c_void,
        );
    }

    /// /// Bridge KVO callback to window; leaked Box lives for the process.
    #[cfg(target_os = "macos")]
    pub fn observe(window: &impl gtk4::prelude::IsA<gtk4::Widget>) {
        use gtk4::prelude::*;
        let window: gtk4::Widget = window.clone().upcast();
        let data = Box::into_raw(Box::new(window)).cast::<std::ffi::c_void>();
        // SAFETY: `data` is a leaked Box holding a GObject reference; the
        // callback only ever runs on the main thread, where GTK objects
        // may be touched, and borrows the box without freeing it.
        unsafe { rappel_observe_accessibility(on_change, data) };
    }

    #[cfg(target_os = "macos")]
    extern "C" fn on_change(data: *mut std::ffi::c_void) {
        // SAFETY: see `observe`; the box is never dropped, just borrowed.
        let window = unsafe { &*data.cast::<gtk4::Widget>() };
        super::apply(window, super::query());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_prefixed_font_names_get_a_quoted_css_override() {
        // Assert: the macOS system font becomes a CSS-safe override.
        assert_eq!(
            document_font_override(".AppleSystemUIFont 12").as_deref(),
            Some(":root { --document-font-family: \".AppleSystemUIFont\"; }")
        );
        // Assert: ordinary names and sizeless values need no override.
        assert_eq!(document_font_override("Adwaita Sans 12"), None);
        assert_eq!(document_font_override("Sans"), None);
    }

    #[test]
    fn defaults_keep_animations_and_normal_contrast() {
        // Arrange & Act
        let prefs = Accessibility::default();

        // Assert
        assert!(!prefs.reduce_motion);
        assert!(!prefs.increase_contrast);
    }

    #[test]
    fn defaults_output_parses_as_booleans() {
        // Arrange: what `defaults read` prints for on, off and missing.
        // Act & Assert
        assert!(macos::parse_bool(Some("1")));
        assert!(macos::parse_bool(Some("true")));
        assert!(!macos::parse_bool(Some("0")));
        assert!(!macos::parse_bool(Some("false")));
        assert!(!macos::parse_bool(None));
    }

    #[test]
    fn missing_keys_read_as_off() {
        // Arrange & Act: a key that cannot exist in the domain.
        let value = macos::universal_access("hsvNoSuchPreference");

        // Assert: missing keys (and non-macOS platforms) mean off.
        assert!(!value);
    }

    #[test]
    fn query_matches_the_os_preferences() {
        // Arrange & Act
        let prefs = query();

        // Assert: off macOS nothing is queried; on macOS the query agrees
        // with reading the same keys directly.
        let expected = Accessibility {
            reduce_motion: cfg!(target_os = "macos") && macos::universal_access("reduceMotion"),
            increase_contrast: cfg!(target_os = "macos")
                && macos::universal_access("increaseContrast"),
        };
        assert_eq!(prefs, expected);
    }

    /// Widget-level checks run on Linux CI under Xvfb; macOS worker
    /// threads and headless runners skip them (see test_util).
    mod widget_tests {
        use super::*;
        use crate::test_util::with_gtk;
        use gtk4::glib;

        /// A realised window plus its display's settings.
        struct Scene {
            window: gtk4::Window,
            settings: gtk4::Settings,
        }

        fn scene() -> Option<Scene> {
            libadwaita::init().ok()?;
            let display = gtk4::gdk::Display::default()?;
            Some(Scene {
                window: gtk4::Window::new(),
                settings: gtk4::Settings::for_display(&display),
            })
        }

        fn pump() {
            let ctx = glib::MainContext::default();
            for _ in 0..20 {
                while ctx.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }

        #[test]
        fn apply_maps_preferences_onto_gtk_and_adwaita() {
            with_gtk(|| {
                let Some(s) = scene() else { return };
                // Act: both accessibility preferences on.
                apply(
                    &s.window,
                    Accessibility {
                        reduce_motion: true,
                        increase_contrast: true,
                    },
                );
                // Assert: animations off, high-contrast class added.
                assert!(!s.settings.is_gtk_enable_animations());
                assert!(s.window.has_css_class("high-contrast"));
                // Act: back to the defaults.
                apply(&s.window, Accessibility::default());
                // Assert: everything restored.
                assert!(s.settings.is_gtk_enable_animations());
                assert!(!s.window.has_css_class("high-contrast"));
                s.window.close();
            });
        }

        #[test]
        fn follow_reacts_to_animation_setting_changes() {
            with_gtk(|| {
                let Some(s) = scene() else { return };
                // Arrange: following starts from the current preferences.
                follow(&s.window);
                let baseline = s.settings.is_gtk_enable_animations();
                // Act: a portal-like source disables animations.
                s.settings.set_gtk_enable_animations(false);
                pump();
                // Assert: the handler kept them disabled…
                assert!(!s.settings.is_gtk_enable_animations());
                // …and re-enabling restores the baseline.
                s.settings.set_gtk_enable_animations(true);
                pump();
                assert_eq!(s.settings.is_gtk_enable_animations(), baseline);
                s.window.close();
            });
        }
    }
}
