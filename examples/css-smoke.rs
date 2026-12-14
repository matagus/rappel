//! Parses the app stylesheet against a live widget tree and fails on any
//! theme parser warning. Runs on the process main thread, so unlike the
//! unit tests it also works on macOS:
//!
//! ```sh
//! cargo run --example css-smoke
//! ```
//!
//! Every selector in `src/ui/window/style.css` gets a matching widget;
//! the window is realised in light, dark and high-contrast so variable
//! expansion is exercised in every appearance.

use std::sync::atomic::{AtomicUsize, Ordering};

// Link the lib crate so the macOS accessibility helper (used by the
// appearance module below) resolves, same as in the real binary.
use rappel as _;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

static PARSER_ERRORS: AtomicUsize = AtomicUsize::new(0);

const CSS: &str = include_str!("../src/ui/window/style.css");

// Only the document-font helper is used here; the rest of the module
// comes along for the ride.
#[allow(dead_code)]
#[path = "../src/ui/appearance.rs"]
mod appearance;

fn main() -> glib::ExitCode {
    adw::init().expect("libadwaita init");

    // Count theme parser warnings instead of letting them scroll past.
    // A writer sees every structured log message, including the theme
    // parser warnings that bypass domain handlers.
    glib::log_set_writer_func(|level, fields| {
        for field in fields {
            if field.key() == "MESSAGE"
                && field
                    .value_str()
                    .is_some_and(|m| m.contains("parser error"))
            {
                PARSER_ERRORS.fetch_add(1, Ordering::SeqCst);
            }
        }
        glib::log_writer_default(level, fields)
    });

    let provider = gtk4::CssProvider::new();
    let mut css = CSS.to_string();
    if let Some(font_override) = appearance::document_font_css() {
        css.push('\n');
        css.push_str(&font_override);
    }
    provider.load_from_bytes(&glib::Bytes::from(css.as_bytes()));
    let display = gtk4::gdk::Display::default().expect("a display");
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let window = adw::ApplicationWindow::builder()
        .title("css-smoke")
        .default_width(600)
        .default_height(800)
        .content(&scene())
        .build();
    window.add_css_class("high-contrast"); // exercise the HC overrides too
    window.present();

    let loop_ = glib::MainLoop::new(None, false);
    let manager = adw::StyleManager::default();
    // Light, then dark: the standalone-color derivation differs per style.
    manager.set_color_scheme(adw::ColorScheme::ForceLight);
    {
        let loop_ = loop_.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            manager.set_color_scheme(adw::ColorScheme::ForceDark);
        });
        let loop2 = loop_.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            loop2.quit();
        });
    }
    loop_.run();
    window.close();

    let errors = PARSER_ERRORS.load(Ordering::SeqCst);
    if errors > 0 {
        eprintln!("css-smoke: {errors} theme parser error(s)");
        return glib::ExitCode::FAILURE;
    }
    println!("css-smoke: stylesheet parsed cleanly in light, dark and high contrast");
    glib::ExitCode::SUCCESS
}

/// One widget per selector family in the stylesheet.
fn scene() -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let quote = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    quote.add_css_class("md-quote");
    quote.append(&gtk4::Label::new(Some("quoted")));
    root.append(&quote);

    let heading = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    heading.add_css_class("prompt-heading");
    heading.append(&gtk4::Label::new(Some("prompt")));
    root.append(&heading);

    let code = gtk4::Label::builder()
        .label("fn main() {}")
        .css_classes(["monospace", "md-code"])
        .build();
    let frame = gtk4::ScrolledWindow::builder()
        .child(&code)
        .css_classes(["md-code-frame", "card"])
        .build();
    root.append(&frame);

    let table = gtk4::Grid::builder().css_classes(["md-table"]).build();
    let cell = gtk4::Label::builder()
        .label("head")
        .css_classes(["md-cell", "heading"])
        .build();
    table.attach(&cell, 0, 0, 1, 1);
    root.append(&table);

    let image = gtk4::Picture::builder().css_classes(["md-image"]).build();
    root.append(&image);

    let output = gtk4::Label::builder()
        .label("tool output")
        .css_classes(["monospace", "caption", "tool-output", "card"])
        .build();
    root.append(&output);

    let chips = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .css_classes(["toolbar"])
        .build();
    for (i, label) in ["Prompts", "Narration", "Tools", "Thinking"]
        .iter()
        .enumerate()
    {
        let chip = gtk4::ToggleButton::builder()
            .label(*label)
            .active(i == 0) // exercise :checked
            .css_classes(["flat", "filter-chip", "caption"])
            .build();
        chips.append(&chip);
    }
    root.append(&chips);

    for class in ["harness-pi", "harness-claude", "harness-codex"] {
        let chip = gtk4::Label::builder()
            .label(class)
            .css_classes(["harness-chip", class, "caption"])
            .build();
        root.append(&chip);
    }

    let fold = gtk4::Expander::builder()
        .label("run")
        .css_classes(["run-fold"])
        .build();
    fold.set_child(Some(&gtk4::Label::new(Some("body"))));
    root.append(&fold);

    let rule = gtk4::Separator::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .css_classes(["item-rule"])
        .build();
    root.append(&rule);

    let meta = gtk4::Label::builder()
        .label("2 prompts · 5 replies · 1,234 tokens")
        .css_classes(["meta-row", "caption", "numeric"])
        .build();
    root.append(&meta);

    // Reply prose uses the document font (libadwaita 1.8+).
    let prose = gtk4::Label::builder()
        .label("reply prose")
        .wrap(true)
        .css_classes(["document"])
        .build();
    root.append(&prose);

    // A fold in a separate card: exercises the mirrored arrow rotation.
    let fold = adw::ExpanderRow::builder().title("fold").build();
    fold.add_row(&gtk4::Label::new(Some("fold body")));
    let folds = gtk4::ListBox::builder()
        .css_classes(["boxed-list-separate"])
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    folds.append(&fold);
    root.append(&folds);

    // A project color square from the sidebar.
    let bullet = gtk4::Box::builder()
        .css_classes(["project-bullet", "color-0"])
        .width_request(12)
        .height_request(12)
        .build();
    root.append(&bullet);

    root
}
