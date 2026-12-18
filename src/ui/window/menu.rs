//! The primary menu and the app-level dialogs it opens: preferences,
//! keyboard shortcuts and about.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::glib::clone;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::prefs;

use super::{SHOW_FILTERS, Ui};

/// The hamburger menu at the far right of the content header bar.
pub(super) fn primary_menu() -> gtk::MenuButton {
    let section = gio::Menu::new();
    section.append(Some("Preferences"), Some("win.preferences"));
    section.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    section.append(Some("About Rappel"), Some("win.about"));
    let menu = gio::Menu::new();
    menu.append_section(None, &section);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main Menu")
        .menu_model(&menu)
        .build()
}

/// Registers the menu's window actions and their standard accelerators.
pub(super) fn connect_actions(ui: &Rc<Ui>, window: &adw::ApplicationWindow) {
    let preferences = gio::SimpleAction::new("preferences", None);
    preferences.connect_activate(clone!(
        #[weak]
        ui,
        #[strong]
        window,
        move |_, _| {
            present_preferences(&ui, &window);
        }
    ));
    window.add_action(&preferences);

    let shortcuts = gio::SimpleAction::new("shortcuts", None);
    shortcuts.connect_activate(clone!(
        #[strong]
        window,
        move |_, _| present_shortcuts(&window)
    ));
    window.add_action(&shortcuts);

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(clone!(
        #[strong]
        window,
        move |_, _| present_about(&window)
    ));
    window.add_action(&about);

    let search = gio::SimpleAction::new("search", None);
    search.connect_activate(clone!(
        #[weak]
        ui,
        move |_, _| {
            // Searching with the sidebar hidden reveals it first.
            if !ui.split.shows_sidebar() {
                ui.split.set_show_sidebar(true);
            }
            let entry = ui.sidebar.search.clone();
            // Focus after the reveal maps the entry.
            glib::idle_add_local_once(move || focus_search_entry(&entry));
        }
    ));
    window.add_action(&search);

    let filter_bar = gio::SimpleAction::new("toggle-filter-bar", None);
    filter_bar.connect_activate(clone!(
        #[weak]
        ui,
        move |_, _| {
            // Only meaningful while reading a session.
            if ui.reader.filter_toggle.is_visible() {
                ui.reader
                    .filter_toggle
                    .set_active(!ui.reader.filter_toggle.is_active());
            }
        }
    ));
    window.add_action(&filter_bar);

    if let Some(app) = window.application() {
        // macOS quirk: <Primary> is stored as <Control> while Cmd events
        // arrive as Meta, so <Primary> accels never fire there. Use Meta
        // explicitly; elsewhere <Primary> follows the platform.
        app.set_accels_for_action("win.preferences", &[&accel("comma")]);
        app.set_accels_for_action("win.shortcuts", &[&accel("question")]);
        app.set_accels_for_action("win.search", &[&accel("f")]);
        app.set_accels_for_action("win.toggle-filter-bar", &[&accel_shift("f")]);
        app.set_accels_for_action("app.quit", &[&accel("q")]);
    }
}

/// The platform's primary-modifier accelerator for a key.
fn accel(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("<Meta>{key}")
    } else {
        format!("<Primary>{key}")
    }
}

/// Same as [`accel`], with Shift added (Ctrl/Cmd+Shift+F: filter bar).
fn accel_shift(key: &str) -> String {
    accel(&format!("<Shift>{key}"))
}

/// GtkSearchEntry itself is not focusable; its editable delegate (the
/// internal GtkText) is.
fn focus_search_entry(entry: &gtk::SearchEntry) {
    let target = entry
        .delegate()
        .map(|d| d.upcast::<gtk::Widget>())
        .unwrap_or_else(|| entry.clone().upcast());
    target.grab_focus();
}

/// Appearance and reading preferences, gathered per the PreferencesDialog
/// docs. Reading rows mirror the filter-bar checks and drive the same state.
fn present_preferences(ui: &Rc<Ui>, window: &adw::ApplicationWindow) {
    let dialog = adw::PreferencesDialog::new();
    let page = adw::PreferencesPage::new();

    let appearance = adw::PreferencesGroup::builder().title("Appearance").build();
    let scheme = adw::ComboRow::builder().title("Color scheme").build();
    scheme.set_model(Some(&gtk::StringList::new(&["System", "Light", "Dark"])));
    let saved = prefs::load_appearance().unwrap_or_default();
    scheme.set_selected(scheme_index(&saved.color_scheme));
    scheme.connect_selected_notify(|row| {
        let name = scheme_name(row.selected());
        prefs::save_appearance(&prefs::Appearance {
            color_scheme: name.to_string(),
        });
        apply_scheme(name);
    });
    appearance.add(&scheme);
    page.add(&appearance);

    let reading = adw::PreferencesGroup::builder()
        .title("Reading")
        .description("Which transcript parts to show")
        .build();
    let filters = ui.reader.state.borrow().filters.clone();
    for (i, (label, field)) in SHOW_FILTERS.iter().enumerate() {
        let mut current = filters.clone();
        let check = ui.reader.show_checks[i].clone();
        let row = adw::SwitchRow::builder()
            .title(*label)
            .active(*field(&mut current))
            .build();
        row.set_use_markup(false);
        row.connect_active_notify(clone!(
            #[weak]
            ui,
            #[strong]
            check,
            move |r| {
                let active = r.is_active();
                {
                    let mut reader = ui.reader.state.borrow_mut();
                    *field(&mut reader.filters) = active;
                    prefs::save(&reader.filters);
                }
                // The check handler persists and re-renders; keep it in step.
                check.set_active(active);
            }
        ));
        reading.add(&row);
    }
    page.add(&reading);

    dialog.add(&page);
    dialog.present(Some(window));
}

const SHORTCUT_NAVIGATION: [(&str, &str); 5] = [
    ("Toggle sidebar", "F9"),
    ("Back", "Escape"),
    ("Search", "<Primary>f"),
    ("Toggle filter bar", "<Primary><Shift>f"),
    ("Clear search / back", "Escape"),
];
const SHORTCUT_APPLICATION: [(&str, &str); 3] = [
    ("Preferences", "<Primary>comma"),
    ("Keyboard shortcuts", "<Primary>question"),
    ("Quit", "<Primary>q"),
];

/// AdwShortcutsDialog needs libadwaita 1.8; older runtimes (e.g.
/// Ubuntu 24.04's 1.5) get the classic GtkShortcutsWindow instead.
fn present_shortcuts(window: &adw::ApplicationWindow) {
    if adw::minor_version() >= 8 {
        present_shortcuts_dialog(window);
    } else {
        present_shortcuts_window(window);
    }
}

fn present_shortcuts_dialog(window: &adw::ApplicationWindow) {
    let dialog = adw::ShortcutsDialog::new();
    [
        ("Navigation", SHORTCUT_NAVIGATION.as_slice()),
        ("Application", SHORTCUT_APPLICATION.as_slice()),
    ]
    .iter()
    .for_each(|&(title, items)| {
        let section = adw::ShortcutsSection::new(Some(title));
        items
            .iter()
            .for_each(|(t, a)| section.add(adw::ShortcutsItem::new(t, a)));
        dialog.add(section);
    });
    dialog.present(Some(window));
}

fn present_shortcuts_window(window: &adw::ApplicationWindow) {
    let shortcuts = gtk::ShortcutsWindow::builder()
        .modal(true)
        .transient_for(window)
        .build();
    let section = gtk::ShortcutsSection::builder()
        .section_name("shortcuts")
        .title("Shortcuts")
        .build();
    [
        ("Navigation", SHORTCUT_NAVIGATION.as_slice()),
        ("Application", SHORTCUT_APPLICATION.as_slice()),
    ]
    .iter()
    .for_each(|&(group_title, items)| {
        let group = gtk::ShortcutsGroup::builder().title(group_title).build();
        items.iter().for_each(|&(title, accelerator)| {
            group.append(
                &gtk::ShortcutsShortcut::builder()
                    .title(title)
                    .accelerator(accelerator)
                    .build(),
            );
        });
        section.append(&group);
    });
    shortcuts.add_section(&section);
    shortcuts.present();
}

/// The about dialog, per the AboutDialog docs.
fn present_about(window: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_icon("io.github.matagus.Rappel")
        .application_name("Rappel")
        .comments("Retrace every climb your agent made.")
        .version(env!("CARGO_PKG_VERSION"))
        .copyright("© 2025 Matagus")
        .license_type(gtk::License::MitX11)
        .website("https://github.com/matagus/rappel")
        .issue_url("https://github.com/matagus/rappel/issues")
        .build()
        .present(Some(window));
}

/// Combo position for a saved scheme name; unknown names mean system.
fn scheme_index(name: &str) -> u32 {
    match name {
        "light" => 1,
        "dark" => 2,
        _ => 0,
    }
}

/// Saved scheme name for a combo position.
fn scheme_name(index: u32) -> &'static str {
    match index {
        1 => "light",
        2 => "dark",
        _ => "system",
    }
}

/// Applies a scheme name to the app-wide style manager.
pub(super) fn apply_scheme(name: &str) {
    const SCHEMES: [adw::ColorScheme; 3] = [
        adw::ColorScheme::PreferLight,
        adw::ColorScheme::ForceLight,
        adw::ColorScheme::ForceDark,
    ];
    adw::StyleManager::default().set_color_scheme(SCHEMES[scheme_index(name) as usize]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_names_and_indices_roundtrip() {
        // Assert: every position maps to a name and back.
        for index in 0..3 {
            assert_eq!(scheme_index(scheme_name(index)), index);
        }
        // Assert: unknown or empty names fall back to system.
        assert_eq!(scheme_index(""), 0);
        assert_eq!(scheme_index("solarized"), 0);
        assert_eq!(scheme_name(99), "system");
    }
}
