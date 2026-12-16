//! Rappel: search Pi Coding Agent sessions, read the replies.

mod prefs;
mod ui;

#[cfg(test)]
#[path = "test_util.rs"]
mod test_util;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;

/// The application ID.
const APP_ID: &str = "io.github.matagus.Rappel";

fn main() -> glib::ExitCode {
    workaround_macos_dialog_flicker();
    silence_known_macos_gdk_noise();
    register_resources();
    // Windows fall back to this icon (taskbar, alt-tab); the about dialog
    // already picks it up via application_icon.
    gtk4::Window::set_default_icon_name(APP_ID);
    let app = adw::Application::builder().application_id(APP_ID).build();
    connect_quit(&app);
    app.connect_activate(ui::window::present);
    app.run()
}

/// The menu code binds Cmd/Ctrl+Q to `app.quit`; without this action the
/// accelerator has nothing to activate and the shortcut silently does
/// nothing (notably Cmd+Q on macOS).
fn connect_quit(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    let app2 = app.clone();
    quit.connect_activate(move |_, _| app2.quit());
    app.add_action(&quit);
}

/// Bundles the app icon so the about dialog and window have an identity.
fn register_resources() {
    let bytes = glib::Bytes::from_static(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/rappel.gresource"
    )));
    if let Ok(resource) = gio::Resource::from_data(&bytes) {
        gio::resources_register(&resource);
    }
}

/// GTK's macOS backend reports broken partial-damage regions, so the window
/// flickers (blanking and repainting) while an AdwDialog animates in — e.g.
/// the delete confirmation (GNOME/gtk#8416). Forcing full redraws avoids it.
/// Must run before GTK initialises: GSK_DEBUG is parsed once, lazily.
fn workaround_macos_dialog_flicker() {
    // Respect an explicit user choice, including an empty GSK_DEBUG.
    if std::env::var_os("GSK_DEBUG").is_some() {
        return;
    }
    if !cfg!(target_os = "macos") {
        return;
    }
    // SAFETY: single-threaded here; no other thread reads the environment yet.
    unsafe { std::env::set_var("GSK_DEBUG", "full-redraw") };
}

/// The macOS backend emits benign frame-clock and live-resize noise:
/// skipped-frame / duplicate-presented warnings from its CVDisplayLink
/// scheduling, and a thaw-without-freeze critical while natively resizing
/// a window (upstream is reworking the macOS freeze/thaw path). Drop only
/// these exact messages, only on macOS; everything else logs as usual.
fn silence_known_macos_gdk_noise() {
    if !cfg!(target_os = "macos") {
        return;
    }
    glib::log_set_writer_func(|level, fields| {
        if fields
            .iter()
            .any(|f| f.key() == "MESSAGE" && f.value_str().is_some_and(is_known_macos_gdk_noise))
        {
            return glib::LogWriterOutput::Handled;
        }
        glib::log_writer_default(level, fields)
    });
}

/// Prefixes of the benign backend messages; the tails vary per occurrence.
fn is_known_macos_gdk_noise(message: &str) -> bool {
    message.starts_with("gdk_frame_timings_presented()")
        || message.starts_with("Duplicate call to gdk_frame_timings_presented()")
        || message.starts_with("gdk_surface_thaw_updates: assertion")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, env_guard, with_gtk};

    #[test]
    fn quit_action_stops_the_running_app() {
        with_gtk(|| {
            // Arrange: non-unique so the test needs no session bus.
            adw::init().expect("libadwaita init");
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.quit-tests")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            connect_quit(&app);
            assert!(app.lookup_action("quit").is_some());
            app.connect_activate(|app| {
                // Hold so only the quit action can end the run: a
                // windowless app otherwise exits right after activate,
                // masking a missing action. Activate while still
                // registered — teardown unregisters before idles fire.
                let _hold = app.hold();
                app.activate_action("quit", None);
            });
            // Act: run until the activate handler pulls the quit action.
            // Fixed argv: run() would parse the test harness's own flags.
            let code = app.run_with_args(&["quit-test"]);
            // Assert: the loop exited cleanly instead of hanging.
            assert_eq!(code, glib::ExitCode::SUCCESS);
        });
    }

    #[test]
    fn flicker_workaround_respects_an_explicit_gsk_debug() {
        // Arrange
        let _guard = env_guard();
        let _gsk = EnvVar::set("GSK_DEBUG", "");

        // Act
        workaround_macos_dialog_flicker();

        // Assert: even an empty explicit choice is left alone.
        assert_eq!(std::env::var_os("GSK_DEBUG").as_deref(), Some("".as_ref()));
    }

    #[test]
    fn flicker_workaround_sets_full_redraw_when_unset() {
        // Arrange
        let _guard = env_guard();
        let _gsk = EnvVar::unset("GSK_DEBUG");

        // Act
        workaround_macos_dialog_flicker();

        // Assert: only the macOS backend needs the workaround.
        let expected = if cfg!(target_os = "macos") {
            Some("full-redraw".to_string())
        } else {
            None
        };
        assert_eq!(std::env::var("GSK_DEBUG").ok(), expected);
    }

    #[test]
    fn known_macos_gdk_noise_matches_only_the_backend_messages() {
        // Assert: the three benign macOS backend messages are recognised.
        assert!(is_known_macos_gdk_noise(
            "gdk_frame_timings_presented() called on skipped frame."
        ));
        assert!(is_known_macos_gdk_noise(
            "Duplicate call to gdk_frame_timings_presented() with different values: presentation time is 16.666ms off from expected"
        ));
        assert!(is_known_macos_gdk_noise(
            "gdk_surface_thaw_updates: assertion 'surface->update_freeze_count > 0' failed"
        ));
        // Assert: anything else — including app-level problems — passes through.
        assert!(!is_known_macos_gdk_noise("Theme parser error: <data>:1:1"));
        assert!(!is_known_macos_gdk_noise(
            "Failed to set text 'x' from markup"
        ));
        assert!(!is_known_macos_gdk_noise(
            "gdk_surface_thaw_updates: other problem"
        ));
        assert!(!is_known_macos_gdk_noise(""));
    }
}
