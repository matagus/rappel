//! End-to-end render smoke test on the process main thread (works on
//! macOS, where the widget unit tests skip):
//!
//! ```sh
//! cargo run --example reader-smoke
//! ```
//!
//! Boots the real UI against a temporary session store, drills into a
//! session, exercises chips/folds/filters/search, and fails on any theme
//! parser warning or missing widget.

use std::sync::atomic::{AtomicUsize, Ordering};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

static PARSER_ERRORS: AtomicUsize = AtomicUsize::new(0);

fn main() -> glib::ExitCode {
    let dir = seed_store();

    adw::init().expect("libadwaita init");
    // Same resource bundle as the real binary, so the app icon resolves.
    let bytes = glib::Bytes::from_static(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/rappel.gresource"
    )));
    if let Ok(resource) = gtk4::gio::Resource::from_data(&bytes) {
        gtk4::gio::resources_register(&resource);
    }
    glib::log_set_writer_func(|level, fields| {
        for field in fields {
            if field.key() == "MESSAGE"
                && field.value_str().is_some_and(|m| {
                    m.contains("parser error")
                        || m.contains("Failed to set text")
                        || m.contains("exceeds")
                })
            {
                PARSER_ERRORS.fetch_add(1, Ordering::SeqCst);
            }
        }
        glib::log_writer_default(level, fields)
    });

    let app = adw::Application::builder()
        .application_id("io.github.matagus.Rappel.reader-smoke")
        .build();
    app.register(None::<&gtk4::gio::Cancellable>)
        .expect("register");
    app.emit_by_name::<()>("startup", &[]);
    ui::window::present(&app);
    pump();

    let window = app
        .active_window()
        .expect("a window")
        .downcast::<adw::ApplicationWindow>()
        .expect("an Adwaita window");
    let root = window.clone().upcast::<gtk4::Widget>();
    exercise_reader(&root);
    exercise_hostile_session(&root);
    exercise_menu(&root, &window);
    window.close();
    let _ = std::fs::remove_dir_all(&dir);

    let errors = PARSER_ERRORS.load(Ordering::SeqCst);
    if errors > 0 {
        eprintln!("reader-smoke: {errors} theme parser error(s)");
        return glib::ExitCode::FAILURE;
    }
    println!("reader-smoke: drill-down, folds, filters and empty states rendered cleanly");
    glib::ExitCode::SUCCESS
}

/// An isolated store with one rich session; env set before anything reads it.
fn seed_store() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rappel-reader-smoke-{}", std::process::id()));
    let proj = dir.join("agent/sessions/proj");
    std::fs::create_dir_all(&proj).unwrap();
    let cwd = proj.to_string_lossy().to_string();
    let long_output = (1..=20)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let session = format!(
        concat!(
            "{{\"type\":\"session\",\"timestamp\":\"2025-01-02T10:00:00Z\",\"cwd\":{cwd}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"fix the bug\"}}]}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"timestamp\":1735812000100,\"content\":[{{\"type\":\"thinking\",\"thinking\":\"hmm\"}},{{\"type\":\"text\",\"text\":\"working on it\"}},{{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"bash\",\"arguments\":{{\"command\":\"cargo test\"}}}},{{\"type\":\"toolCall\",\"id\":\"c2\",\"name\":\"read\",\"arguments\":{{\"path\":\"src/main.rs\"}}}}]}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"c1\",\"isError\":true,\"timestamp\":1735812000900,\"content\":[{{\"type\":\"text\",\"text\":{output}}}]}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"c2\",\"timestamp\":1735812000500,\"content\":\"file body\"}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":\"all done\\n\\n```rust\\nfn main() {{}}\\n```\"}}}}\n",
        ),
        cwd = serde_json::to_string(&cwd).unwrap(),
        output = serde_json::to_string(&long_output).unwrap(),
    );
    std::fs::write(proj.join("rich.jsonl"), session).unwrap();
    // A second session shaped like real agent transcripts: markup-hostile
    // characters in titles and commands, a wide table, a long code line.
    let wide = format!(
        concat!(
            "{{\"type\":\"session\",\"timestamp\":\"2025-01-01T10:00:00Z\",\"cwd\":{cwd}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"i added a <link> entry & more\"}}]}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"timestamp\":1735725600100,\"content\":[{{\"type\":\"toolCall\",\"id\":\"w1\",\"name\":\"bash\",\"arguments\":{{\"command\":\"cd /tmp/research && cargo build 2>&1 | tail -40\"}}}}]}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"w1\",\"timestamp\":1735725600900,\"content\":\"ok\"}}}}\n",
            "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":{reply}}}}}\n",
        ),
        cwd = serde_json::to_string(&cwd).unwrap(),
        reply = serde_json::to_string(&wide_reply()).unwrap(),
    );
    std::fs::write(proj.join("wide.jsonl"), wide).unwrap();
    // SAFETY: single-threaded startup, before GTK or the stores init.
    unsafe {
        std::env::set_var("PI_CODING_AGENT_DIR", dir.join("agent"));
        std::env::set_var("CLAUDE_CONFIG_DIR", dir.join("no-claude"));
        std::env::set_var("CODEX_HOME", dir.join("no-codex"));
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
    }
    dir
}

/// Markdown with a wide table and a long code line: neither may stretch
/// the window, and the & / < in it must survive as plain text.
fn wide_reply() -> String {
    let url = "https://example.com/a/very/long/path/segment/that/never/wraps/aaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    format!(
        "done & dusted\n\n| Command | Docs | Notes |\n| --- | --- | --- |\n\
         | `cd /tmp && cat a.md b.md` | {url} | {url} |\n\
         | `cargo build 2>&1` | {url} | {url} |\n\n\
         See /{} for details.\n\n\
         ```text\n{}\n```\n",
        "very/long/path/segment/".repeat(15),
        "x".repeat(400)
    )
}

/// Drill down, exercise chips/folds/filters/search against the live UI.
fn exercise_reader(root: &gtk4::Widget) {
    // Drill down: project row, then session row.
    let sidebar = find_list(root, "navigation-sidebar").expect("the sidebar");
    sidebar.select_row(Some(&sidebar.row_at_index(0).expect("a project row")));
    pump();
    let sessions = find_list(root, "boxed-list").expect("the sessions list");
    assert!(
        sessions
            .row_at_index(0)
            .expect("a session row")
            .is::<adw::ActionRow>(),
        "session rows should be action rows"
    );
    sessions.emit_by_name::<()>("row-activated", &[&sessions.row_at_index(0).unwrap()]);
    pump();
    assert_eq!(stack_page(root), Some("reader".into()));

    // The session menu only exists while reading a session, and the
    // sidebar toggle uses the HIG icon (bundled with the app).
    check_reader_chrome(root);

    // Chips on: thinking + tools render the folds as expander rows.
    for chip in chips(root) {
        if matches!(chip.label().as_deref(), Some("Thinking" | "Tools")) {
            chip.set_active(true);
        }
    }
    pump();
    let folds = expander_rows(root);
    assert!(
        folds.iter().any(|e| e.has_css_class("run-fold")),
        "a run fold; folds={}",
        folds.len()
    );
    assert!(folds.iter().any(|e| e.has_css_class("thinking-fold")));
    assert!(folds.iter().any(|e| e.has_css_class("error")));
    // Collapsed folds point the arrow down (rotated 180 degrees).
    let node = fold_arrow_node(root, "run-fold");
    assert!(
        node.contains("rotate(180)"),
        "collapsed run arrow rotated: {node}"
    );
    // Call folds nest inside the (still collapsed) run row.
    assert_eq!(
        folds
            .iter()
            .filter(|e| e.has_css_class("call-fold"))
            .count(),
        2,
        "both call folds reachable while the run is collapsed"
    );

    exercise_fold_all(root, &folds);

    exercise_filters(root);

    // A search with no matches swaps in the no-results status page
    // (via the All-results row, as the reader keeps its pane while typing).
    let search = descendants(root)
        .into_iter()
        .find_map(|w| w.downcast::<gtk4::SearchEntry>().ok())
        .expect("the search entry");
    search.set_text("zzz-no-such-text");
    pump();
    let sidebar = find_list(root, "navigation-sidebar").expect("the sidebar");
    sidebar.select_row(Some(&sidebar.row_at_index(0).expect("the all-results row")));
    pump();
    assert_eq!(stack_page(root), Some("no-results".into()));
    // The header follows the pane: no stale project/query title.
    let title = window_title(root);
    assert_eq!(title.title(), "No results");
    assert!(title.subtitle().contains("zzz-no-such-text"));
    search.set_text("");
    pump();
    assert_eq!(window_title(root).title(), "All results");
}

/// Expand all opens runs and thinking (and flips their arrows); a second
/// click collapses them again.
fn exercise_fold_all(root: &gtk4::Widget, folds: &[adw::ExpanderRow]) {
    let fold_all = buttons(root)
        .into_iter()
        .find(|b| b.label().as_deref() == Some("Expand all"))
        .expect("the expand-all button");
    fold_all.emit_clicked();
    pump();
    assert!(
        folds
            .iter()
            .filter(|e| e.has_css_class("run-fold") || e.has_css_class("thinking-fold"))
            .all(|e| e.is_expanded())
    );
    // Expanded folds flip the arrow back up.
    assert!(
        !fold_arrow_node(root, "run-fold").contains("rotate(180)"),
        "expanded run arrow flipped"
    );
    fold_all.emit_clicked();
    pump();
}

/// Reader-only chrome: the session menu is visible, the sidebar toggle
/// carries the HIG icon.
fn check_reader_chrome(root: &gtk4::Widget) {
    let session_menu = descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::MenuButton>().ok())
        .find(|b| b.icon_name().as_deref() == Some("view-more-symbolic"))
        .expect("the session menu");
    assert!(session_menu.is_visible());
    assert!(
        descendants(root)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::ToggleButton>().ok())
            .any(|b| b.icon_name().as_deref() == Some("sidebar-show-symbolic")),
        "the sidebar toggle uses the HIG icon"
    );
}

/// The advanced filters popover opens with switch rows.
fn exercise_filters(root: &gtk4::Widget) {
    let filters = descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::MenuButton>().ok())
        .find(|b| b.label().as_deref() == Some("Filters"))
        .expect("the filters menu button");
    filters.set_active(true);
    pump();
    let switches = descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<adw::SwitchRow>().ok())
        .collect::<Vec<_>>();
    assert!(
        switches
            .iter()
            .any(|s| s.title() == "Only runs with errors"),
        "the errors-only switch"
    );
    assert!(
        switches.iter().any(|s| s.title() == "bash"),
        "the bash switch"
    );
    filters.set_active(false); // close the popover
    pump();
}

/// The markup-hostile session: titles render as plain text, and the
/// wide table/code must not push the split view past the window width.
fn exercise_hostile_session(root: &gtk4::Widget) {
    let sidebar = find_list(root, "navigation-sidebar").expect("the sidebar");
    sidebar.select_row(Some(&sidebar.row_at_index(0).expect("the project row")));
    pump();
    let sessions = find_list(root, "boxed-list").expect("the sessions list");
    sessions.emit_by_name::<()>("row-activated", &[&sessions.row_at_index(1).unwrap()]);
    pump();
    assert_eq!(stack_page(root), Some("reader".into()));
    let folds = expander_rows(root);
    assert!(
        folds.iter().any(|e| e.title().contains("&&")),
        "the command fold keeps its ampersands: {:?}",
        folds.iter().map(|e| e.title()).collect::<Vec<_>>()
    );
    let split = descendants(root)
        .into_iter()
        .find_map(|w| w.downcast::<adw::OverlaySplitView>().ok())
        .expect("the split view");
    let (min, _, _, _) = split.measure(gtk4::Orientation::Horizontal, -1);
    assert!(
        min <= 1000,
        "split view minimum width {min}px fits the window"
    );
}

/// The primary menu opens real About and Preferences dialogs.
fn exercise_menu(root: &gtk4::Widget, window: &adw::ApplicationWindow) {
    assert!(
        descendants(root)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk4::MenuButton>().ok())
            .any(|b| b.icon_name().as_deref() == Some("open-menu-symbolic")),
        "the primary menu button"
    );
    assert!(
        gtk4::IconTheme::for_display(&gtk4::gdk::Display::default().unwrap())
            .has_icon("io.github.matagus.Rappel"),
        "the bundled app icon resolves"
    );
    exercise_about(window);
    exercise_preferences(window);
    exercise_shortcuts_and_search(root, window);
}

fn exercise_about(window: &adw::ApplicationWindow) {
    let actions = gtk4::gio::ActionGroup::from(window.clone());
    actions.activate_action("about", None);
    pump();
    let about = window
        .visible_dialog()
        .and_downcast::<adw::AboutDialog>()
        .expect("the about dialog");
    assert_eq!(about.application_name(), "Rappel");
    about.close();
    pump();
}

fn exercise_preferences(window: &adw::ApplicationWindow) {
    let actions = gtk4::gio::ActionGroup::from(window.clone());
    actions.activate_action("preferences", None);
    pump();
    let prefs = window
        .visible_dialog()
        .and_downcast::<adw::PreferencesDialog>()
        .expect("the preferences dialog");
    let page = prefs.clone().upcast::<gtk4::Widget>();
    assert!(
        descendants(&page)
            .into_iter()
            .filter_map(|w| w.downcast::<adw::ComboRow>().ok())
            .any(|r| r.title() == "Color scheme"),
        "the color scheme combo"
    );
    let switches: Vec<String> = descendants(&page)
        .into_iter()
        .filter_map(|w| w.downcast::<adw::SwitchRow>().ok())
        .map(|r| r.title().to_string())
        .collect();
    assert!(
        ["Prompts", "Narration", "Tools", "Thinking"]
            .iter()
            .all(|title| switches.iter().any(|s| s == title)),
        "the reading rows"
    );
    prefs.close();
    pump();
}

fn exercise_shortcuts_and_search(root: &gtk4::Widget, window: &adw::ApplicationWindow) {
    let actions = gtk4::gio::ActionGroup::from(window.clone());
    actions.activate_action("shortcuts", None);
    pump();
    let shortcuts = window
        .visible_dialog()
        .and_downcast::<adw::ShortcutsDialog>()
        .expect("the shortcuts dialog");
    shortcuts.close();
    pump();

    // The search action focuses the entry's internal text.
    actions.activate_action("search", None);
    pump();
    let entry = descendants(root)
        .into_iter()
        .find_map(|w| w.downcast::<gtk4::SearchEntry>().ok())
        .expect("the search entry");
    let text = descendants(&entry.upcast())
        .into_iter()
        .find_map(|w| w.downcast::<gtk4::Text>().ok())
        .expect("the search entry's internal text");
    assert!(text.has_focus(), "search action focuses the entry");
}

// The UI modules are private to the binary; pull them in by path so the
// smoke test drives the exact production code.
#[path = "../src/prefs.rs"]
mod prefs;
#[path = "../src/ui/mod.rs"]
mod ui;

fn pump() {
    let ctx = glib::MainContext::default();
    for _ in 0..30 {
        while ctx.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn descendants(root: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let mut out = Vec::new();
    let mut child = root.first_child();
    while let Some(c) = child {
        out.push(c.clone());
        out.extend(descendants(&c));
        child = c.next_sibling();
    }
    out
}

fn find_list(root: &gtk4::Widget, class: &str) -> Option<gtk4::ListBox> {
    descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::ListBox>().ok())
        .find(|l| l.has_css_class(class))
}

fn stack_page(root: &gtk4::Widget) -> Option<String> {
    descendants(root)
        .into_iter()
        .find_map(|w| w.downcast::<gtk4::Stack>().ok())
        .and_then(|s| s.visible_child_name().map(|n| n.to_string()))
}

fn chips(root: &gtk4::Widget) -> Vec<gtk4::ToggleButton> {
    descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::ToggleButton>().ok())
        .filter(|b| b.has_css_class("filter-chip"))
        .collect()
}

fn buttons(root: &gtk4::Widget) -> Vec<gtk4::Button> {
    descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Button>().ok())
        .collect()
}

fn expander_rows(root: &gtk4::Widget) -> Vec<adw::ExpanderRow> {
    descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<adw::ExpanderRow>().ok())
        .collect()
}

fn window_title(root: &gtk4::Widget) -> adw::WindowTitle {
    descendants(root)
        .into_iter()
        .find_map(|w| w.downcast::<adw::WindowTitle>().ok())
        .expect("the window title")
}

/// Serialized render node of one fold's arrow image: the rotation shows
/// up as a transform, so this catches arrows that never flip.
fn fold_arrow_node(root: &gtk4::Widget, class: &str) -> String {
    fn arrow(w: &gtk4::Widget) -> Option<gtk4::Image> {
        if let Some(img) = w.downcast_ref::<gtk4::Image>()
            && img.has_css_class("expander-row-arrow")
        {
            return Some(img.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(a) = arrow(&ch) {
                return Some(a);
            }
            c = ch.next_sibling();
        }
        None
    }
    let row = expander_rows(root)
        .into_iter()
        .find(|e| e.has_css_class(class))
        .unwrap_or_else(|| panic!("a {class} fold"));
    let img = arrow(&row.upcast()).expect("the fold arrow");
    let paintable = gtk4::WidgetPaintable::new(Some(&img));
    let snap = gtk4::Snapshot::new();
    paintable.snapshot(&snap, 16.0, 50.0);
    let node = snap.to_node().expect("a render node");
    String::from_utf8_lossy(&node.serialize()).to_string()
}
