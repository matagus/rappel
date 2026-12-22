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
    #[cfg(target_os = "macos")]
    set_macos_dock_icon();
    let app = adw::Application::builder().application_id(APP_ID).build();
    connect_quit(&app);
    connect_app_menu_forwarders(&app);
    app.connect_activate(ui::window::present);
    app.run()
}

/// The menu code binds Cmd/Ctrl+Q to `app.quit`; without this action the
/// accelerator has nothing to activate and the shortcut silently does
/// nothing (notably Cmd+Q on macOS).
fn connect_quit(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[strong]
        app,
        move |_, _| app.quit()
    ));
    app.add_action(&quit);
}

/// GTK's macOS backend builds the native application menu from
/// gtkapplication-quartz.ui: "About" activates `app.about` and
/// "Preferences" activates `app.preferences`. Rappel's dialogs hang off
/// window actions (`win.about`, `win.preferences`), so without these
/// app-level forwarders the native menu items stay disabled. Registered
/// on every platform — inert where there is no native menu — so the
/// forwarding logic stays covered by tests, which run under Xvfb on Linux.
fn connect_app_menu_forwarders(app: &adw::Application) {
    for (name, target) in [("about", "win.about"), ("preferences", "win.preferences")] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[strong]
            app,
            move |_, _| {
                // GApplication.activate_action does not route "win." names (it
                // looks them up verbatim in the app group), so activate on the
                // window itself: widget resolution maps "win." to the window's
                // own actions, reusing the hamburger menu's dialogs as-is.
                if let Some(window) = app.active_window() {
                    let _ = gtk4::prelude::WidgetExt::activate_action(&window, target, None);
                }
            }
        ));
        app.add_action(&action);
    }
}

/// GTK's quartz backend never sets NSApplication.applicationIconImage, so
/// even when launched via `open Rappel.app` the Dock falls back to a generic
/// (terminal-looking) tile. Load the bundle's own Rappel.icns explicitly.
/// No-op off macOS or when no bundle icon can be located (e.g. `cargo run`
/// from a source checkout). Note: launching the bare `rappel` binary from a
/// terminal still shows the terminal's icon — macOS attributes that Dock
/// tile to the responsible terminal process; use `open …/Rappel.app`.
#[cfg(target_os = "macos")]
fn set_macos_dock_icon() {
    let Some(path) = macos_bundle_icon_path() else {
        return;
    };
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return;
    };
    // SAFETY: main thread, before GTK initialises; the shim only reads the
    // path and assigns an NSImage on the lazily-created NSApplication.
    unsafe { rappel_set_dock_icon(c_path.as_ptr()) };
}

/// Locate `Rappel.icns` inside the .app bundle this executable belongs to.
/// Handles both layouts: the binary inside Contents/MacOS, and Homebrew's
/// launcher script there while the real binary sits in the Cellar with the
/// bundle under <prefix>/libexec or <prefix>/share.
#[cfg(target_os = "macos")]
fn macos_bundle_icon_path() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let mut candidates: Vec<PathBuf> = Vec::new();
    // Walk up from the executable; at each ancestor that could be a bundle
    // Contents dir or a Homebrew prefix, probe the known icon locations.
    for ancestor in exe.ancestors().skip(1) {
        // Binary directly inside Contents/MacOS (or a dev build tree).
        candidates.push(ancestor.join("Resources/Rappel.icns"));
        // Homebrew layout: <prefix>/Cellar/rappel/<ver>/bin/rappel with the
        // bundle at <prefix>/libexec/Rappel.app (symlinked into share).
        for dir in ["libexec", "share"] {
            candidates.push(
                ancestor
                    .join(dir)
                    .join("Rappel.app/Contents/Resources/Rappel.icns"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn rappel_set_dock_icon(icon_path: *const std::ffi::c_char);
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
    fn app_menu_forwarders_are_registered() {
        with_gtk(|| {
            adw::init().expect("libadwaita init");
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.app-menu-presence-tests")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            connect_app_menu_forwarders(&app);
            assert!(app.lookup_action("about").is_some());
            assert!(app.lookup_action("preferences").is_some());
        });
    }

    #[test]
    fn app_menu_forwarders_reach_the_active_window() {
        use std::cell::RefCell;
        use std::rc::Rc;

        with_gtk(|| {
            adw::init().expect("libadwaita init");
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.macos-menu-forward-tests")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            connect_app_menu_forwarders(&app);
            let hits = Rc::new(RefCell::new(Vec::new()));
            let hits2 = hits.clone();
            app.connect_activate(move |app| {
                let _hold = app.hold();
                let window = adw::ApplicationWindow::new(app);
                for name in ["about", "preferences"] {
                    let action = gio::SimpleAction::new(name, None);
                    let hits3 = hits2.clone();
                    action.connect_activate(move |_, _| hits3.borrow_mut().push(name));
                    window.add_action(&action);
                }
                window.present();
                // The native menu activates through widget resolution, not
                // GApplication.activate_action (which ignores the "app."/
                // "win." prefixes and would silently no-op). Activation is
                // synchronous, so both hits land before we quit.
                let _ = gtk4::prelude::WidgetExt::activate_action(&window, "app.about", None);
                let _ = gtk4::prelude::WidgetExt::activate_action(&window, "app.preferences", None);
                app.quit();
            });
            let code = app.run_with_args(&["macos-menu-test"]);
            assert_eq!(code, glib::ExitCode::SUCCESS);
            assert_eq!(*hits.borrow(), vec!["about", "preferences"]);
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
