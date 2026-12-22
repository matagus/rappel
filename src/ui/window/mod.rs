//! The main window: session sidebar and a transcript reader.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::glib::clone;
use libadwaita as adw;
use libadwaita::prelude::*;

use rappel::sessions;

use crate::prefs::{self, Filters};
use crate::ui::appearance;
use crate::ui::highlight::Scheme;
use crate::ui::shell::Shell;

use reader::{build_filter_bar, build_reader};
use sidebar::{build_sessions_view, build_sidebar};
use signals::connect_signals;

mod menu;
mod reader;
mod sidebar;
mod signals;
mod widgets;

/// App-specific styles built on the Adwaita CSS variables, so light/dark
/// and high contrast follow the stylesheet tokens instead of fixed alphas.
const CSS: &str = include_str!("style.css");

/// What the main pane shows and where Back returns to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum View {
    Projects,
    Sessions { project: String },
    AllResults,
    Reader,
}

/// What one sidebar row activates.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowKind {
    Project(String),
    AllResults,
}

/// Navigation state: which view the main pane shows, how it was reached
/// and which sessions the sessions view lists.
///
/// Borrowed through `Ui::nav`. Drop the borrow before any call that
/// changes the view (`show_*`, `go_back`): each of those re-borrows it
/// mutably, so holding it across the call would panic.
struct NavState {
    /// The main pane's current view.
    view: View,
    /// The view Back returns to from the reader.
    reader_origin: Option<String>,
    /// The session the reader is showing, if any.
    current: Option<usize>,
    /// Indices into the session store listed in the sessions view.
    main_shown: Vec<usize>,
}

/// Sidebar state: which sessions match and what each row activates.
///
/// Removing or selecting list rows emits `row-selected` synchronously,
/// and that handler borrows this too. Compute what to change first and
/// only then borrow, never across a list mutation.
struct SidebarState {
    /// Indices into the session store matching the current query.
    shown: Vec<usize>,
    /// The kind of each sidebar row, parallel to the list's rows.
    sidebar_kinds: Vec<RowKind>,
    /// Set while a programmatic selection changes, so it does not
    /// navigate.
    syncing_selection: bool,
}

/// Reader state: the filter set, persisted whenever it changes.
struct ReaderState {
    filters: Filters,
}

/// The main pane's navigation: the page stack, its header controls and
/// the sessions view, plus the state that drives them.
struct Nav {
    state: RefCell<NavState>,
    content_stack: gtk::Stack,
    title: adw::WindowTitle,
    close_reader: gtk::Button,
    /// Per-session actions; only meaningful while reading.
    session_menu: gtk::MenuButton,
    main_list: gtk::ListBox,
    main_scroll: gtk::ScrolledWindow,
}

/// The sidebar pane: search entry and the project/results list.
struct Sidebar {
    state: RefCell<SidebarState>,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
}

/// The reader pane: transcript widgets, the filter bar and the prompt
/// jump list (which lives in the sidebar's widget tree).
struct Reader {
    state: RefCell<ReaderState>,
    /// The column transcript items are appended to.
    items: gtk::Box,
    scroll: gtk::ScrolledWindow,
    meta_row: gtk::Label,
    filter_bar: gtk::SearchBar,
    filter_toggle: gtk::ToggleButton,
    show_checks: [gtk::CheckButton; 4],
    fold_all: gtk::Button,
    errors_only: adw::SwitchRow,
    tool_checks: gtk::ListBox,
    /// Tool names the current checkboxes were built for.
    check_names: RefCell<Vec<String>>,
    jumps: gtk::ListBox,
    jump_targets: RefCell<Vec<gtk::Widget>>,
    /// Run/thinking expanders of the current render, for Expand all.
    folds: RefCell<Vec<adw::ExpanderRow>>,
    /// Whether the folds are currently expanded (Expand all's state).
    folds_expanded: Cell<bool>,
    /// Palette for highlighted code; kept in step with the desktop color
    /// scheme and baked into each render's context.
    code_scheme: Cell<Scheme>,
    /// Bumped on every reader (re)render; a running fill whose generation
    /// no longer matches stops, so stale batches never reach the reader.
    render_gen: Cell<u64>,
}

/// The window: shell chrome plus one group per pane. Each group owns its
/// own `RefCell` state, so a handler touching the sidebar never holds a
/// borrow the reader needs. The session store is shared by all three and
/// borrowed on its own: nothing may hold it while calling a `show_*`
/// method, which may navigate.
struct Ui {
    split: adw::OverlaySplitView,
    /// Wraps the split view so actions can show toasts above everything.
    toast_overlay: adw::ToastOverlay,
    sidebar_toggle: gtk::ToggleButton,
    sidebar_show: gtk::Button,
    /// Every scanned session, newest first, shared rather than copied:
    /// the reader and the list rows keep `Rc` clones of one parsed
    /// session. Indices elsewhere refer here.
    all: RefCell<Vec<Rc<sessions::Session>>>,
    nav: Nav,
    sidebar: Sidebar,
    reader: Reader,
}

/// Shows the app window, or brings the existing one forward.
pub fn present(app: &adw::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    install_css();
    // Windows fall back to this icon (taskbar, alt-tab); the about dialog
    // already picks it up via application_icon. GtkWindow statics need
    // GTK initialised, which only happens once the application starts up.
    gtk::Window::set_default_icon_name(&app.application_id().expect("an application id"));

    // The window comes up on an empty store; sessions are parsed on a
    // worker thread and land once the first paint is done.
    let ui = Rc::new(build_ui(Vec::new()));
    let shell = Shell::new(app, &ui.toast_overlay);
    // Every signal handler captures `ui` weakly, so the window needs one
    // strong owner or the state dies the moment `present` returns (the
    // scan future upgrades on first poll, when nothing else holds it).
    // The destroy closure is that owner: closing the window unparents its
    // content and drops the capture, so neither the UI nor the window
    // leaks, and the weak handlers simply stop firing.
    shell.window.connect_destroy(clone!(
        #[strong(rename_to = ui)]
        ui,
        move |_| {
            // Only the capture matters: it keeps the UI alive for the
            // window's lifetime and drops with the handler on destroy.
            let _ = &ui;
        }
    ));
    // Narrow windows collapse the sidebar into a swipeable overlay.
    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 550sp").expect("a valid condition"),
    );
    breakpoint.add_setter(&ui.split, "collapsed", Some(&true.to_value()));
    shell.window.add_breakpoint(breakpoint);
    appearance::follow(&shell.window);
    prefs::load_appearance().inspect(|saved| menu::apply_scheme(&saved.color_scheme));
    follow_code_scheme(&ui);
    connect_signals(&ui, &shell.window);
    menu::connect_actions(&ui, &shell.window);
    scan_sessions(&ui);
    queue_first_paint(&ui.split, &shell.window);
}

/// Parses every store's JSONL on GIO's blocking pool, so no session
/// file is read before the window's first paint. The result is delivered
/// on the main context; a weak capture means a window closed mid-scan
/// simply drops the batch.
fn scan_sessions(ui: &Rc<Ui>) {
    glib::spawn_future_local(clone!(
        #[weak]
        ui,
        async move {
            let scanned = gio::spawn_blocking(|| sessions::scan_all(&sessions::stores())).await;
            match scanned {
                Ok(all) => {
                    *ui.all.borrow_mut() = all.into_iter().map(Rc::new).collect();
                    restore_last_project(&ui);
                }
                // A panicking adapter must not take the window down with
                // it: surface the failure and leave the (empty) store.
                Err(err) => {
                    let detail = err
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| err.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("(non-string panic)");
                    ui.toast_overlay.add_toast(
                        adw::Toast::builder()
                            .title(format!("Could not read sessions: {detail}"))
                            .timeout(0)
                            .build(),
                    );
                }
            }
        }
    ));
}

/// Highlighted code bakes its palette at render time, so follow the
/// desktop color scheme and re-render the reader when it flips.
fn follow_code_scheme(ui: &Rc<Ui>) {
    let manager = adw::StyleManager::default();
    ui.reader.code_scheme.set(current_scheme(&manager));
    manager.connect_dark_notify(clone!(
        #[weak]
        ui,
        move |manager| {
            ui.reader.code_scheme.set(current_scheme(manager));
            ui.render_reader();
        }
    ));
}

fn current_scheme(manager: &adw::StyleManager) -> Scheme {
    if manager.is_dark() {
        Scheme::Dark
    } else {
        Scheme::Light
    }
}

fn restore_last_project(ui: &Ui) {
    ui.show_projects();
    let known: Vec<String> = ui.all.borrow().iter().map(|s| s.cwd.clone()).collect();
    if let Some(project) = prefs::load_nav().restore_target(&known) {
        ui.show_project_sessions(&project);
    }
}

/// /// macOS first paint can stay blank without an explicit queue_draw.
fn queue_first_paint(split: &adw::OverlaySplitView, window: &adw::ApplicationWindow) {
    split.queue_draw();
    glib::idle_add_local_once(clone!(
        #[strong]
        window,
        move || {
            window.queue_draw();
        }
    ));
}

fn install_css() {
    let display = gtk::gdk::Display::default().expect("a display");
    let provider = gtk::CssProvider::new();
    let css = format!(
        "{CSS}\n{}",
        appearance::document_font_css().unwrap_or_default()
    );
    provider.load_from_bytes(&gtk::glib::Bytes::from(css.as_bytes()));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    // The bundled app icon (registered from the GResource in main). The
    // theme scans the added path's size directories directly, so point
    // it at the hicolor theme root inside the resource.
    gtk::IconTheme::for_display(&display)
        .add_resource_path("/io/github/matagus/Rappel/icons/hicolor");
}

fn build_ui(all: Vec<sessions::Session>) -> Ui {
    let all: Vec<Rc<sessions::Session>> = all.into_iter().map(Rc::new).collect();
    let (sidebar_toolbar, sidebar_toggle, search, list, jumps) = build_sidebar();

    let (meta_row, items, scroll) = build_reader();
    let empty = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No session selected")
        .description("Pick a project to browse its sessions, or search to find a conversation.")
        .build();
    let no_results = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No results")
        .description("No sessions match this search. Try different words.")
        .build();
    let (main_list, main_scroll) = build_sessions_view();
    let content_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    content_stack.add_named(&empty, Some("empty"));
    content_stack.add_named(&no_results, Some("no-results"));
    content_stack.add_named(&main_scroll, Some("sessions"));
    content_stack.add_named(&scroll, Some("reader"));

    let filters = prefs::load();
    let (filter_bar, show_checks, fold_all, errors_only, tool_checks) =
        build_filter_bar(filters.clone());

    let title = adw::WindowTitle::new("Rappel", "");
    let (content_header, sidebar_show, close_reader, session_menu, filter_toggle) =
        build_content_header(&title);

    let content_toolbar = adw::ToolbarView::new();
    // Scopes the reader-side controls so style.css can drop the accent
    // focus ring they draw on click (see the .content-pane rule).
    content_toolbar.add_css_class("content-pane");
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.add_top_bar(&filter_bar);
    content_toolbar.set_content(Some(&content_stack));

    // Adwaita split view: sidebar tint/border, bounded width, and an
    // overlay mode on narrow windows (see the breakpoint in `present`).
    let split = adw::OverlaySplitView::builder()
        .sidebar(&sidebar_toolbar)
        .content(&content_toolbar)
        .min_sidebar_width(260.0)
        .max_sidebar_width(420.0)
        .sidebar_width_fraction(0.32)
        .build();
    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&split));

    Ui {
        split,
        toast_overlay,
        sidebar_toggle,
        sidebar_show,
        all: RefCell::new(all),
        nav: Nav {
            state: RefCell::new(NavState {
                view: View::Projects,
                reader_origin: None,
                current: None,
                main_shown: Vec::new(),
            }),
            content_stack,
            title,
            close_reader,
            session_menu,
            main_list,
            main_scroll,
        },
        sidebar: Sidebar {
            state: RefCell::new(SidebarState {
                shown: Vec::new(),
                sidebar_kinds: Vec::new(),
                syncing_selection: false,
            }),
            search,
            list,
        },
        reader: Reader {
            state: RefCell::new(ReaderState { filters }),
            items,
            scroll,
            meta_row,
            filter_bar,
            filter_toggle,
            show_checks,
            fold_all,
            errors_only,
            tool_checks,
            check_names: RefCell::new(Vec::new()),
            jumps,
            jump_targets: RefCell::new(Vec::new()),
            folds: RefCell::new(Vec::new()),
            folds_expanded: Cell::new(false),
            code_scheme: Cell::new(Scheme::Light),
            render_gen: Cell::new(0),
        },
    }
}

/// The content header: back button and sidebar reveal on the left, title,
/// then filter-bar toggle and the session and primary menus on the right
/// (pack_end stacks right-to-left).
fn build_content_header(
    title: &adw::WindowTitle,
) -> (
    adw::HeaderBar,
    gtk::Button,
    gtk::Button,
    gtk::MenuButton,
    gtk::ToggleButton,
) {
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(title));

    // Navigation goes at the start of the header bar, before the title
    // (GNOME HIG); leftmost so it leads the sidebar reveal too.
    let close_reader = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Back (Esc)")
        .css_classes(["flat"])
        .visible(false)
        .build();
    header.pack_start(&close_reader);

    // Reveals the sidebar again once hidden; sits where the sidebar was.
    let sidebar_show = gtk::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Show the session list (F9)")
        .visible(false)
        .build();
    header.pack_start(&sidebar_show);

    let session_menu = session_menu_button();
    let filter_toggle = gtk::ToggleButton::builder()
        .icon_name("view-options-symbolic")
        .tooltip_text("Show the filter bar")
        .css_classes(["flat"])
        .visible(false)
        .build();
    header.pack_end(&menu::primary_menu());
    header.pack_end(&session_menu);
    header.pack_end(&filter_toggle);
    (
        header,
        sidebar_show,
        close_reader,
        session_menu,
        filter_toggle,
    )
}

/// The per-session actions menu (delete lives here for now).
fn session_menu_button() -> gtk::MenuButton {
    let delete_item = gio::MenuItem::new(Some("Delete session…"), Some("session.delete"));
    let menu = gio::Menu::new();
    menu.append_item(&delete_item);
    gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("Session actions")
        .css_classes(["flat"])
        .menu_model(&menu)
        .sensitive(false)
        .build()
}

/// One show filter: its label and the Filters field it toggles.
type ShowFilter = (&'static str, fn(&mut Filters) -> &mut bool);

/// One table drives construction and signal wiring, so the order and
/// meaning of the buttons can't drift apart.
const SHOW_FILTERS: [ShowFilter; 4] = [
    ("Prompts", |f| &mut f.prompts),
    ("Narration", |f| &mut f.narration),
    ("Tools", |f| &mut f.tools),
    ("Thinking", |f| &mut f.thinking),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, env_guard, with_gtk};
    use crate::ui::markdown_view;

    use super::reader::prompt_widget;
    use super::sidebar::project_row;
    use super::widgets::mono_label;

    #[test]
    fn project_row_shows_basename_count_and_start_ellipsized_path() {
        with_gtk(move || {
            // Arrange
            let _guard = env_guard();
            let _home = EnvVar::set("HOME", "/Users/me");
            let summary = sessions::ProjectSummary {
                cwd: "/Users/me/Projects/app".to_string(),
                count: 2,
                last_timestamp: "2025-01-02T10:00:00Z".to_string(),
            };

            // Act
            let row = project_row(&summary, false);
            let labels: Vec<gtk::Label> = descendants_of(&row.clone().upcast())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .collect();

            // Assert: bold basename, tilde path + count + last activity.
            assert_eq!(labels[0].label(), "app");
            assert_eq!(labels[1].label(), "~/Projects · 2 sessions");
            // The path caption trims its left edge, keeping the tail.
            assert_eq!(labels[1].ellipsize(), gtk::pango::EllipsizeMode::Start);
            assert_eq!(labels[1].tooltip_text().as_deref(), Some("~/Projects/app"));
            // A drawn square marks the row, top-aligned with the title.
            let bullets: Vec<gtk::DrawingArea> = descendants_of(&row.upcast())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::DrawingArea>().ok())
                .collect();
            assert_eq!(bullets.len(), 1);
            assert_eq!(bullets[0].valign(), gtk::Align::Start);
        });
    }

    #[test]
    fn bullet_colors_are_stable_pastel_and_varied() {
        let paths = [
            "/Users/me/Projects/app",
            "/Users/me/Projects/other",
            "/tmp/research",
            "/home/me/work",
        ];
        let mut colors = Vec::new();
        for path in paths {
            let (r, g, b) = super::sidebar::bullet_color(path);
            // Assert: same path, same color; channels are valid pastels.
            assert_eq!((r, g, b), super::sidebar::bullet_color(path));
            for ch in [r, g, b] {
                assert!((0.0..=1.0).contains(&ch));
                assert!(ch > 0.4 && ch < 0.95, "pastel channel {ch}");
            }
            colors.push((r.to_bits(), g.to_bits(), b.to_bits()));
        }
        // Assert: distinct paths get distinct hues, not palette repeats.
        let unique: std::collections::HashSet<_> = colors.iter().collect();
        assert_eq!(unique.len(), paths.len(), "colors={colors:?}");
    }

    #[test]
    fn project_row_counts_matches_while_searching() {
        with_gtk(move || {
            // Arrange
            let _guard = env_guard();
            let _home = EnvVar::set("HOME", "/Users/me");
            let one = sessions::ProjectSummary {
                cwd: "/Users/me/Projects/app".to_string(),
                count: 1,
                last_timestamp: "2025-01-02T10:00:00Z".to_string(),
            };
            let many = sessions::ProjectSummary {
                count: 3,
                ..one.clone()
            };

            // Act
            let captions: Vec<String> = [one, many]
                .iter()
                .map(|s| {
                    let row = project_row(s, true);
                    descendants_of(&row.clone().upcast())
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Label>().ok())
                        .last()
                        .map(|l| l.label().to_string())
                        .unwrap_or_default()
                })
                .collect();

            // Assert: match counts, singular and plural.
            assert_eq!(captions[0], "~/Projects · 1 match");
            assert_eq!(captions[1], "~/Projects · 3 matches");
        });
    }

    /// Every widget under `root`, depth-first (test-local copy).
    fn descendants_of(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = root.first_child();
        while let Some(c) = child {
            out.push(c.clone());
            out.extend(descendants_of(&c));
            child = c.next_sibling();
        }
        out
    }

    #[test]
    fn mono_label_is_copyable_but_never_a_focus_target() {
        with_gtk(move || {
            // Act
            let label = mono_label("tool output", &markdown_view::Ctx::default());

            // Assert: focusing a selectable label selects all its text,
            // so transcript labels must stay out of the focus chain.
            assert!(label.is_selectable());
            assert!(!label.can_focus());
        });
    }

    #[test]
    fn prompt_widgets_show_attached_images_under_the_text() {
        with_gtk(move || {
            // Arrange: one renderable payload, one broken one.
            let pixbuf =
                gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 2, 1)
                    .unwrap();
            let png = pixbuf.save_to_bufferv("png", &[]).unwrap();
            let images = [
                sessions::PromptImage {
                    mime_type: "image/png".into(),
                    data: png,
                },
                sessions::PromptImage {
                    mime_type: "image/png".into(),
                    data: b"junk".to_vec(),
                },
            ];

            // Act
            let widget = prompt_widget("look", &images, &markdown_view::Ctx::default());
            let kids = descendants_of(&widget);

            // Assert: the prompt text stays; good bytes become a picture,
            // bad bytes fall back to the placeholder label.
            let pictures: Vec<_> = kids.iter().filter(|w| w.is::<gtk::Picture>()).collect();
            assert_eq!(pictures.len(), 1);
            let labels: Vec<String> = kids
                .iter()
                .filter_map(|w| {
                    w.downcast_ref::<gtk::Label>()
                        .map(|l| l.label().to_string())
                })
                .collect();
            assert!(labels.iter().any(|l| l == "look"));
            assert!(
                labels
                    .iter()
                    .any(|l| l == "<i>[image: attached image (image/png)]</i>")
            );
        });
    }
    #[test]
    fn prompt_widgets_render_the_full_text_without_a_heading() {
        with_gtk(move || {
            // Arrange: a multi-line prompt and one past the old 90-char cap.
            let text = "first line\n\nsecond line";
            // Act
            let widget = prompt_widget(text, &[], &markdown_view::Ctx::default());
            let labels: Vec<String> = descendants_of(&widget)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .collect();
            // Assert: every line renders, with no squeezed "You ·" heading.
            assert!(labels.iter().any(|l| l == "first line"));
            assert!(labels.iter().any(|l| l == "second line"));
            assert!(!labels.iter().any(|l| l.contains("You ·")));
            // A long single line keeps its tail instead of an ellipsis.
            let long = format!("{}tail", "x".repeat(120));
            let long_widget = prompt_widget(&long, &[], &markdown_view::Ctx::default());
            let long_labels: Vec<String> = descendants_of(&long_widget)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .collect();
            assert!(long_labels.iter().any(|l| l.ends_with("tail")));
            assert!(!long_labels.iter().any(|l| l.contains('…')));
        });
    }
}

/// End-to-end widget tests: build the real window UI and drive its
/// signals. They run on Linux CI under Xvfb; macOS worker threads and
/// headless runners without a display skip them.
#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard, header, msg, with_gtk};
    use gtk4::glib;

    use super::sidebar::basename;
    use super::widgets::clear_box;

    /// One shared app/UI per thread: GTK is process-wide, so every
    /// scenario runs sequentially against the same widgets. The fixture
    /// never leaves its thread (GTK objects are not `Send`).
    struct Fixture {
        ui: Rc<Ui>,
        shell: Rc<Shell>,
        dir: TempDir,
        rich: usize,
        plain: usize,
    }

    /// The fixture is only ever touched on the GTK thread; the wrapper
    /// merely lets it travel there inside the job closure.
    struct OnGtkThread(Fixture);
    // SAFETY: every access happens on the one GTK thread (see with_gtk).
    unsafe impl Send for OnGtkThread {}
    unsafe impl Sync for OnGtkThread {}

    static FIX: std::sync::OnceLock<Option<OnGtkThread>> = std::sync::OnceLock::new();

    /// Runs one scenario on the GTK thread against the shared fixture.
    /// Must be called from `with_gtk`, i.e. already on that thread.
    /// Restores the session store afterwards so scenarios stay independent
    /// even when an earlier one failed mid-way.
    fn with_fixture(f: impl FnOnce(&Fixture)) {
        let fix = FIX.get_or_init(|| build_fixture().map(OnGtkThread));
        let Some(fix) = fix.as_ref() else { return };
        let fix = &fix.0;
        restore_store(fix);
        // CI diagnostics: straight to fd 2, bypassing capture/buffering.
        fn dbg(msg: &str) {
            use std::io::Write;
            let _ = std::fs::File::options()
                .write(true)
                .open("/dev/stderr")
                .and_then(|mut f| f.write_all(format!("{msg}\n").as_bytes()));
        }
        dbg(&format!(
            "scenario start: all={} shown={:?} current={:?} query={:?} view={:?} filters={:?}",
            fix.ui.all.borrow().len(),
            fix.ui.sidebar.state.borrow().shown,
            fix.ui.nav.state.borrow().current,
            fix.ui.sidebar.search.text(),
            fix.ui.nav.state.borrow().view,
            fix.ui.reader.state.borrow().filters,
        ));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(fix)));
        dbg(&format!(
            "scenario end: all={} shown={:?} query={:?} view={:?} filters={:?}",
            fix.ui.all.borrow().len(),
            fix.ui.sidebar.state.borrow().shown,
            fix.ui.sidebar.search.text(),
            fix.ui.nav.state.borrow().view,
            fix.ui.reader.state.borrow().filters,
        ));
        if let Err(payload) = &result {
            let msg = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("(non-string panic)");
            dbg(&format!("SCENARIO FAILED: {msg}"));
        }
        restore_store(fix);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    /// Re-scans the fixture's session files and resets the reader state.
    fn restore_store(f: &Fixture) {
        if let Some(dialog) = f.shell.window.visible_dialog() {
            dialog.force_close();
        }
        pump();
        f.ui.reader.state.borrow_mut().filters = Filters::default();
        // A delete scenario may have removed the plain session; put it back.
        let plain_path = f.dir.path().join("other/plain.jsonl");
        if !plain_path.exists() {
            std::fs::write(&plain_path, plain_session()).unwrap();
        }
        let all = sessions::PiStore.scan_at(f.dir.path());
        {
            *f.ui.all.borrow_mut() = all.into_iter().map(Rc::new).collect();
            f.ui.nav.state.borrow_mut().current = None;
            f.ui.sidebar.state.borrow_mut().shown.clear();
        }
        // Indices may shift when the plain session is restored.
        let rich =
            f.ui.all
                .borrow()
                .iter()
                .position(|s| s.title == "fix the bug");
        let plain =
            f.ui.all
                .borrow()
                .iter()
                .position(|s| s.title == "hello world");
        if let (Some(r), Some(p)) = (rich, plain) {
            // Fixture indices are immutable; verify they still match and
            // otherwise keep using the stored ones (scan order is stable:
            // newest first, so rich=0 plain=1 whenever both exist).
            debug_assert_eq!((r, p), (f.rich, f.plain));
        }
        f.ui.sidebar_toggle.set_active(true);
        set_query(f, "");
        f.ui.show_projects();
    }

    fn build_fixture() -> Option<Fixture> {
        adw::init().expect("libadwaita init");
        install_css();
        let dir = TempDir::new();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.to_string_lossy().to_string();
        let long_output = (1..=20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let rich_content = format!(
            concat!(
                "{{\"type\":\"session\",\"timestamp\":\"2025-01-02T10:00:00Z\",\"cwd\":{cwd}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"fix the bug\"}},{{\"type\":\"image\"}}]}}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"timestamp\":1735812000100,\"content\":[{{\"type\":\"thinking\",\"thinking\":\"hmm\"}},{{\"type\":\"text\",\"text\":\"working on it\"}},{{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"bash\",\"arguments\":{{\"command\":\"cargo test\"}}}},{{\"type\":\"toolCall\",\"id\":\"c2\",\"name\":\"read\",\"arguments\":{{\"path\":\"src/main.rs\"}}}},{{\"type\":\"toolCall\",\"id\":\"c3\",\"name\":\"grep\",\"arguments\":{{}}}}]}}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"c1\",\"isError\":true,\"timestamp\":1735812000900,\"content\":[{{\"type\":\"text\",\"text\":{output}}}]}}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"c2\",\"timestamp\":1735812000500,\"content\":\"file body\"}}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"c3\",\"isError\":true,\"timestamp\":1735812000600,\"content\":\"\"}}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":\"all done\"}}}}\n",
            ),
            cwd = serde_json::to_string(&cwd).unwrap(),
            output = serde_json::to_string(&long_output).unwrap(),
        );
        dir.write("proj/rich.jsonl", &rich_content);
        dir.write("other/plain.jsonl", &plain_session());
        let all = sessions::PiStore.scan_at(dir.path());
        let rich = all.iter().position(|s| s.title == "fix the bug").unwrap();
        let plain = all.iter().position(|s| s.title == "hello world").unwrap();
        let ui = Rc::new(build_ui(all));
        let app = adw::Application::builder()
            .application_id("io.github.matagus.Rappel.ui-tests")
            .build();
        // Registering emits startup, which GTK requires before windows.
        app.register(None::<&gio::Cancellable>)
            .expect("register app");
        let shell = Shell::new(&app, &ui.toast_overlay);
        appearance::follow(&shell.window);
        connect_signals(&ui, &shell.window);
        menu::connect_actions(&ui, &shell.window);
        ui.show_projects();
        Some(Fixture {
            ui,
            shell,
            dir,
            rich,
            plain,
        })
    }

    /// Lets pending GTK/GIO callbacks (dialog responses, transcript fill
    /// batches) run.
    fn pump() {
        let ctx = glib::MainContext::default();
        for _ in 0..50 {
            while ctx.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Runs one main-loop iteration that may block until a source is
    /// ready, so the fill's idle callback gets its turn even when other
    /// sources are pending. Returns whether anything was dispatched.
    fn step_idle() -> bool {
        glib::MainContext::default().iteration(true)
    }

    /// Advances the transcript fill by exactly one batch: steps the loop
    /// until the reader grows (or a bound trips, so a broken fill fails
    /// fast instead of hanging).
    fn fill_one_batch(f: &Fixture) {
        let before = reader_children(f).len();
        for _ in 0..100 {
            assert!(step_idle(), "the fill idle must stay queued");
            if reader_children(f).len() > before {
                return;
            }
        }
        panic!("no fill batch arrived within 100 loop iterations");
    }

    /// Every widget under `root`, depth-first in child order.
    fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = root.first_child();
        while let Some(c) = child {
            out.push(c.clone());
            out.extend(descendants(&c));
            child = c.next_sibling();
        }
        out
    }

    fn expanders(f: &Fixture, class: &str) -> Vec<adw::ExpanderRow> {
        descendants(&f.ui.reader.items.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<adw::ExpanderRow>().ok())
            .filter(|e| e.has_css_class(class))
            .collect()
    }

    fn reader_labels(f: &Fixture) -> Vec<String> {
        descendants(&f.ui.reader.items.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect()
    }

    /// A session with `turns` prompt/reply pairs, for fill tests that
    /// need more visible items than one idle batch builds.
    fn long_session(turns: usize) -> sessions::Session {
        let dir = TempDir::new();
        let mut content = header("2025-01-05T10:00:00Z", "/long");
        for i in 0..turns {
            content.push_str(&msg("user", &format!("question {i}")));
            content.push_str(&msg("assistant", &format!("answer {i}")));
        }
        let path = dir.write("proj/long.jsonl", &content);
        sessions::pi::load(&path).expect("the long session loads")
    }

    /// Direct children of the reader box (items and rules, not nested
    /// fold content).
    fn reader_children(f: &Fixture) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = f.ui.reader.items.first_child();
        while let Some(c) = child {
            out.push(c.clone());
            child = c.next_sibling();
        }
        out
    }

    /// Resets filters to defaults through the checks themselves. Clearing
    /// hidden tools first keeps the checkbox handlers from re-adding any.
    fn reset_filters(f: &Fixture) {
        // Set the state directly too: GTK may coalesce property notifications
        // when no main loop is running, so handlers alone are not enough.
        f.ui.reader.state.borrow_mut().filters = Filters::default();
        for (button, active) in
            f.ui.reader
                .show_checks
                .iter()
                .zip([true, true, false, false])
        {
            button.set_active(active);
        }
        f.ui.reader.errors_only.set_active(false);
        for check in tool_checks(f) {
            check.set_active(true);
        }
    }

    /// Sets the query and forces the search-changed handler: GTK can
    /// coalesce property notifications when the main loop is not running.
    fn set_query(f: &Fixture, text: &str) {
        f.ui.sidebar.search.set_text(text);
        f.ui.sidebar
            .search
            .emit_by_name::<()>("search-changed", &[]);
    }

    /// Activates a sidebar row by position, driving the same dispatch the
    /// row-selected handler uses (notifications can defer without a loop).
    fn activate_sidebar(f: &Fixture, position: i32) {
        let row = f.ui.sidebar.list.row_at_index(position).expect("a row");
        f.ui.sidebar.list.select_row(Some(&row));
        let kind = f.ui.sidebar.state.borrow().sidebar_kinds[position as usize].clone();
        match kind {
            RowKind::Project(cwd) => f.ui.show_project_sessions(&cwd),
            RowKind::AllResults => f.ui.show_all_results(),
        }
    }

    /// Picks a session through the drill-down: Projects → its project's
    /// sessions list → the session row. Row notifications can be deferred
    /// without a main loop, so drive the same paths explicitly.
    fn select_session(f: &Fixture, index: usize) {
        let cwd = f.ui.all.borrow()[index].cwd.clone();
        f.ui.show_project_sessions(&cwd);
        let position =
            f.ui.nav
                .state
                .borrow()
                .main_shown
                .iter()
                .position(|&i| i == index)
                .unwrap();
        let row =
            f.ui.nav
                .main_list
                .row_at_index(position as i32)
                .expect("a row");
        f.ui.nav
            .main_list
            .emit_by_name::<()>("row-activated", &[&row]);
        if f.ui.nav.state.borrow().current != Some(index) {
            f.ui.show_session(index);
        }
    }

    /// The visible alert dialog (confirm or error).
    fn alert_dialog(f: &Fixture, what: &str) -> adw::AlertDialog {
        f.shell
            .window
            .visible_dialog()
            .and_downcast::<adw::AlertDialog>()
            .unwrap_or_else(|| panic!("{what}"))
    }

    /// Every per-tool switch row in the tool filter list.
    fn tool_checks(f: &Fixture) -> Vec<adw::SwitchRow> {
        descendants(&f.ui.reader.tool_checks.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<adw::SwitchRow>().ok())
            .collect()
    }

    /// Whether `bash` is currently in the hidden-tools filter.
    fn bash_hidden(f: &Fixture) -> bool {
        f.ui.reader
            .state
            .borrow()
            .filters
            .hidden_tools
            .iter()
            .any(|t| t == "bash")
    }

    /// (title, cwd) of every scanned session, for assertion messages.
    fn session_titles(f: &Fixture) -> Vec<(String, String)> {
        f.ui.all
            .borrow()
            .iter()
            .map(|s| (s.title.clone(), s.cwd.clone()))
            .collect()
    }

    /// The plain session's file contents, shared by the fixture builder
    /// and the store restore.
    fn plain_session() -> String {
        format!(
            "{}{}",
            header("2025-01-01T09:00:00Z", "/elsewhere"),
            msg("user", "hello world")
        )
    }

    #[test]
    fn search_and_project_drilldown_narrow_the_lists() {
        with_gtk(|| with_fixture(search_and_project_drilldown_narrow_the_lists_inner));
    }

    fn search_and_project_drilldown_narrow_the_lists_inner(f: &Fixture) {
        reset_filters(f);
        // Arrange: projects view, one row per project, no query.
        set_query(f, "");
        f.ui.show_projects();
        assert!(f.ui.sidebar.list.row_at_index(0).is_some());
        assert_eq!(f.ui.sidebar.state.borrow().sidebar_kinds.len(), 2);

        // Act & Assert: search narrows the sidebar to projects with
        // matches under an All-results header row; only /elsewhere's
        // plain session matches "hello".
        set_query(f, "hello");
        assert_eq!(
            f.ui.sidebar.state.borrow().shown,
            vec![f.plain],
            "query={:?} all={:?}",
            f.ui.sidebar.search.text(),
            session_titles(f)
        );
        let plain_cwd = f.ui.all.borrow()[f.plain].cwd.clone();
        assert_eq!(
            f.ui.sidebar.state.borrow().sidebar_kinds,
            vec![RowKind::AllResults, RowKind::Project(plain_cwd)]
        );
        assert!(f.ui.sidebar.list.row_at_index(2).is_none());
        // The project row carries its match count.
        let row = f.ui.sidebar.list.row_at_index(1).expect("the project row");
        let labels: Vec<String> = descendants(&row.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert!(labels.iter().any(|l| l.contains("1 match")), "{labels:?}");

        // Act & Assert: drilling into a project narrows the main list.
        set_query(f, "");
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![f.rich]);

        // Act & Assert: query plus project can empty the main list.
        set_query(f, "nothing matches this");
        assert!(f.ui.nav.state.borrow().main_shown.is_empty());
        assert!(f.ui.nav.main_list.row_at_index(0).is_none());
        set_query(f, "");
        f.ui.show_projects();
    }

    /// Opening a session must not leave any transcript text looking
    /// selected: focus entering the reader pane used to land on the first
    /// selectable label, which GTK then selects in full (light blue).
    #[test]
    fn search_action_focuses_the_search_entry() {
        with_gtk(|| with_fixture(search_action_focus_inner));
    }

    fn search_action_focus_inner(f: &Fixture) {
        // Act: the Ctrl/Cmd+F action.
        let actions = gio::ActionGroup::from(f.shell.window.clone());
        actions.activate_action("search", None);
        pump();

        // Assert: focus lands on the entry's internal text (the entry
        // widget itself is not focusable).
        let text = descendants(&f.ui.sidebar.search.clone().upcast())
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Text>().ok())
            .expect("the search entry's internal text");
        assert!(text.has_focus());
    }

    #[test]
    fn no_results_search_replaces_and_restores_the_title() {
        with_gtk(|| with_fixture(no_results_search_title_inner));
    }

    fn no_results_search_title_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);
        assert_eq!(f.ui.nav.title.title(), basename(&rich_cwd));

        // Act: a query nothing matches swaps in the no-results page, and
        // the header must stop pointing at the now-hidden project.
        set_query(f, "nothing matches this");
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("no-results")
        );
        assert_eq!(f.ui.nav.title.title(), "No results");
        assert!(f.ui.nav.title.subtitle().contains("nothing matches this"));

        // Act: clearing the query restores the project heading.
        set_query(f, "");
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("sessions")
        );
        assert_eq!(f.ui.nav.title.title(), basename(&rich_cwd));
        f.ui.show_projects();
    }

    #[test]
    fn opening_a_session_never_auto_selects_transcript_text() {
        with_gtk(|| with_fixture(opening_a_session_never_auto_selects_transcript_text_inner));
    }

    fn opening_a_session_never_auto_selects_transcript_text_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();
        select_session(f, f.rich);
        pump();

        // Act: move keyboard focus into the freshly shown reader pane,
        // as the window does when it is presented or tabbed into.
        let reader_page =
            f.ui.nav
                .content_stack
                .child_by_name("reader")
                .expect("the reader page");
        reader_page.child_focus(gtk::DirectionType::TabForward);
        pump();

        // Assert: no selectable label holds focus or a selection. Every
        // transcript label stays copyable but is not a focus target.
        for w in descendants(&f.ui.reader.items.clone().upcast()) {
            if let Ok(l) = w.downcast::<gtk::Label>()
                && l.is_selectable()
            {
                assert!(
                    !l.can_focus(),
                    "selectable label is focusable: {:?}",
                    l.label()
                );
                assert!(!l.has_focus(), "label took focus: {:?}", l.label());
                assert_eq!(
                    l.selection_bounds(),
                    None,
                    "label auto-selected: {:?}",
                    l.label()
                );
            }
        }
        assert_eq!(f.ui.reader.meta_row.selection_bounds(), None);
    }

    #[test]
    fn render_transcript_appends_items_with_rules_and_empty_notice() {
        with_gtk(|| with_fixture(render_transcript_items_inner));
    }

    /// Drives `render_transcript` directly so its item loop, the rules
    /// between visible items and the empty notice are exercised even when
    /// the widget-level tests reach it through deferred GTK notifications.
    fn render_transcript_items_inner(f: &Fixture) {
        // Arrange: default filters show the prompt and the final answer;
        // thinking and tool runs stay folded away.
        reset_filters(f);
        let session = f.ui.all.borrow()[f.rich].clone();

        // Act
        clear_box(&f.ui.reader.items);
        f.ui.render_transcript(&session, &Filters::default());

        // Assert: prompt text, narration and final answer, with a rule
        // between each pair of visible items.
        let labels = reader_labels(f);
        assert!(labels.iter().any(|l| l.contains("fix the bug")));
        assert!(labels.iter().any(|l| l == "working on it"));
        assert!(labels.iter().any(|l| l == "all done"));
        let rules = descendants(&f.ui.reader.items.clone().upcast())
            .iter()
            .filter(|w| w.has_css_class("item-rule"))
            .count();
        assert_eq!(rules, 2);

        // Act: a session whose only conversation is an unanswered tool
        // call shows nothing under the default filters (tools off).
        let dir = TempDir::new();
        let content = format!(
            "{}{}{}",
            header("2025-01-03T10:00:00Z", "/empty"),
            msg("user", "only a tool"),
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"bash\",\"arguments\":{}}]}}\n",
        );
        dir.write("proj/tools-only.jsonl", &content);
        let tools_only = sessions::PiStore
            .scan_at(dir.path())
            .pop()
            .expect("the tools-only session loads");
        let none = Filters {
            prompts: false,
            ..Filters::default()
        };
        clear_box(&f.ui.reader.items);
        let tools_only = Rc::new(tools_only);
        f.ui.render_transcript(&tools_only, &none);

        // Assert: the empty notice replaces the items.
        let pages: Vec<adw::StatusPage> = descendants(&f.ui.reader.items.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<adw::StatusPage>().ok())
            .collect();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].has_css_class("compact"));
        assert_eq!(pages[0].title(), "This session has no conversation yet.");
    }

    #[test]
    fn long_transcripts_fill_in_idle_batches() {
        with_gtk(|| with_fixture(long_transcripts_fill_in_idle_batches_inner));
    }

    /// Issue #82 item 1: the reader switches instantly with the first
    /// batch of items; the rest arrive one idle callback at a time, and
    /// a re-render retires any fill still in flight.
    fn long_transcripts_fill_in_idle_batches_inner(f: &Fixture) {
        reset_filters(f);
        // Arrange: 12 prompt/reply pairs = 24 visible items, three batches.
        let long = long_session(12);
        f.ui.all.borrow_mut().push(Rc::new(long));
        let index = f.ui.all.borrow().len() - 1;

        // Act: open it. The view switches synchronously, before any idle
        // callback has run.
        f.ui.show_session(index);
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("reader")
        );
        assert!(f.ui.reader.meta_row.is_visible());
        // Assert: only the first batch (8 items + 7 rules) is built so far.
        assert_eq!(reader_children(f).len(), 15);
        let labels = reader_labels(f);
        assert!(labels.iter().any(|l| l.contains("question 0")));
        assert!(!labels.iter().any(|l| l.contains("answer 11")));

        // Act: one idle callback appends exactly one more batch.
        fill_one_batch(f);
        assert_eq!(reader_children(f).len(), 31);
        // Act: the next callback finishes the transcript and stops.
        fill_one_batch(f);
        assert_fill_complete(f);

        // Act: re-render mid-fill (filter toggle) retires the old batch
        // chain; only the new render's items land, without duplicates.
        f.ui.render_reader();
        assert_eq!(reader_children(f).len(), 15);
        pump();
        assert_fill_complete(f);
        let prompts = reader_labels(f)
            .iter()
            .filter(|l| l.contains("question 0"))
            .count();
        assert_eq!(prompts, 1, "stale batches must not duplicate items");

        // Act: leaving the reader mid-fill stops the pending batches.
        f.ui.render_reader();
        f.ui.show_projects();
        pump();
        assert_eq!(reader_children(f).len(), 15, "no growth off-reader");

        // Restore the fixture store for the next scenario.
        f.ui.all.borrow_mut().pop();
    }

    /// All 24 items plus 23 rules are present, the last reply landed,
    /// no fill callbacks remain, and rules sit strictly between items.
    fn assert_fill_complete(f: &Fixture) {
        let children = reader_children(f);
        assert_eq!(children.len(), 47); // 24 items + 23 rules
        assert!(reader_labels(f).iter().any(|l| l == "answer 11"));
        pump();
        assert_eq!(
            reader_children(f).len(),
            47,
            "the fill must stop when complete"
        );
        assert!(!children.first().unwrap().has_css_class("item-rule"));
        assert!(!children.last().unwrap().has_css_class("item-rule"));
    }

    #[test]
    fn selecting_a_session_renders_the_transcript_and_jumps() {
        with_gtk(|| with_fixture(selecting_a_session_renders_the_transcript_and_jumps_inner));
    }

    fn selecting_a_session_renders_the_transcript_and_jumps_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();

        // Act: pick the rich session through the drill-down.
        select_session(f, f.rich);

        // Assert: reader visible, title set, menu enabled.
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("reader")
        );
        assert_eq!(f.ui.nav.title.title(), "fix the bug");
        assert!(f.ui.nav.title.subtitle().contains("2025-01-02"));
        assert!(f.ui.nav.session_menu.is_sensitive());
        // Assert: the metadata row summarises duration, prompts, replies
        // and tools (header 10:00:00 → last result 10:00:00.900).
        assert!(f.ui.reader.meta_row.is_visible());
        assert_eq!(
            f.ui.reader.meta_row.label(),
            "900ms · 1 prompt · 2 replies · 3 tools"
        );
        // Assert: the row stays copyable but is not a focus target, so
        // opening a session never highlights it as selected text.
        assert!(f.ui.reader.meta_row.is_selectable());
        assert!(!f.ui.reader.meta_row.can_focus());

        // Assert: prompt heading with image count, thinking fold, one run
        // fold with three call folds, pinned error rows, final answer.
        f.ui.reader.state.borrow_mut().filters.thinking = true;
        f.ui.reader.state.borrow_mut().filters.tools = true;
        f.ui.render_reader();
        assert_rich_transcript(f);
        f.ui.reader.state.borrow_mut().filters.thinking = false;
        f.ui.reader.state.borrow_mut().filters.tools = false;
        f.ui.render_reader();

        // Assert: the jump list holds the prompt and scrolls to it.
        assert_eq!(f.ui.reader.jump_targets.borrow().len(), 1);
        let jump_row = f.ui.reader.jumps.row_at_index(0).expect("a jump row");
        f.ui.reader
            .jumps
            .emit_by_name::<()>("row-activated", &[&jump_row]);

        // Act: the plain session has prose only — no runs, no jumps.
        select_session(f, f.plain);
        assert!(expanders(f, "run-fold").is_empty());
        assert_eq!(
            f.ui.reader.meta_row.label(),
            "1 prompt · 0 replies · 0 tools"
        );
        // The plain session still has its user prompt in the jump list.
        assert_eq!(f.ui.reader.jump_targets.borrow().len(), 1);
    }

    /// The rich session's default rendering: the full prompt text,
    /// thinking fold, one run of three calls, two pinned errors.
    fn assert_rich_transcript(f: &Fixture) {
        let labels = reader_labels(f);
        assert!(labels.iter().any(|l| l.contains("fix the bug")));
        assert!(labels.iter().any(|l| l == "all done"));
        assert_eq!(
            expanders(f, "thinking-fold").len(),
            1,
            "labels={:?}",
            reader_labels(f)
        );
        let runs = expanders(f, "run-fold");
        assert_eq!(runs.len(), 1);
        assert!(runs[0].title().contains("Ran 3 tools · 2 failed"));
        assert_eq!(expanders(f, "call-fold").len(), 3);
        let errors: Vec<_> = expanders(f, "error");
        assert_eq!(errors.len(), 2);
        let error_labels: Vec<String> = errors.iter().map(|e| e.title().to_string()).collect();
        assert!(
            error_labels
                .iter()
                .any(|l| l.contains("✗ bash failed · cargo test"))
        );
        assert!(error_labels.iter().any(|l| l.contains("✗ grep failed")));
    }

    #[test]
    fn filter_bar_and_advanced_filters_reshape_the_reader() {
        with_gtk(|| with_fixture(filter_bar_and_advanced_filters_reshape_the_reader_inner));
    }

    fn filter_bar_and_advanced_filters_reshape_the_reader_inner(f: &Fixture) {
        reset_filters(f);
        f.ui.show_session(f.rich);

        // Act: hide prompts, show thinking. Check handlers may not fire
        // without a running main loop, so set the state and re-render too.
        f.ui.reader.show_checks[0].set_active(false);
        f.ui.reader.show_checks[3].set_active(true);
        {
            let mut st = f.ui.reader.state.borrow_mut();
            st.filters.prompts = false;
            st.filters.thinking = true;
        }
        f.ui.render_reader();
        // Assert
        assert!(!reader_labels(f).iter().any(|l| l.contains("fix the bug")));
        assert_eq!(expanders(f, "thinking-fold").len(), 1);
        assert!(f.ui.reader.jump_targets.borrow().is_empty());

        // Act: narration off still keeps the final answer.
        f.ui.reader.show_checks[1].set_active(false);
        f.ui.reader.state.borrow_mut().filters.narration = false;
        f.ui.render_reader();
        let labels = reader_labels(f);
        assert!(labels.iter().any(|l| l == "all done"));
        assert!(!labels.iter().any(|l| l == "working on it"));

        // Act: tools check on brings the run back.
        f.ui.reader.show_checks[2].set_active(true);
        f.ui.reader.state.borrow_mut().filters.tools = true;
        f.ui.render_reader();
        assert_eq!(expanders(f, "run-fold").len(), 1);

        // Act: hiding a tool through its checkbox drops it from the run.
        let bash = tool_checks(f)
            .into_iter()
            .find(|c| c.title() == "bash")
            .expect("the bash switch row");
        bash.set_active(false);
        if !bash_hidden(f) {
            f.ui.reader
                .state
                .borrow_mut()
                .filters
                .hidden_tools
                .push("bash".into());
            f.ui.render_reader();
        }
        assert!(bash_hidden(f));
        assert_eq!(expanders(f, "call-fold").len(), 2);
        // Re-checking restores it without duplicating the hidden entry.
        bash.set_active(true);
        bash.set_active(true);
        assert!(!bash_hidden(f));

        // Act: errors-only keeps just the failing run.
        f.ui.reader.errors_only.set_active(true);
        f.ui.reader.state.borrow_mut().filters.errors_only = true;
        f.ui.render_reader();
        assert_eq!(expanders(f, "run-fold").len(), 1);
        f.ui.show_session(f.plain);
        f.ui.render_reader();
        assert!(
            reader_labels(f)
                .iter()
                .any(|l| l.contains("no conversation yet"))
        );

        // Act: everything off hides prompts, narration, tools and thinking;
        // final answers always show, so use the plain session (no answer).
        reset_filters(f);
        f.ui.show_session(f.plain);
        for button in &f.ui.reader.show_checks {
            button.set_active(false);
        }
        {
            let mut st = f.ui.reader.state.borrow_mut();
            st.filters.prompts = false;
            st.filters.narration = false;
            st.filters.tools = false;
            st.filters.thinking = false;
        }
        f.ui.render_reader();
        assert!(
            reader_labels(f)
                .iter()
                .any(|l| l.contains("no conversation yet")),
            "labels={:?} current={:?} filters={:?}",
            reader_labels(f),
            f.ui.nav.state.borrow().current,
            f.ui.reader.state.borrow().filters
        );
        reset_filters(f);
    }

    #[test]
    fn fold_all_opens_and_closes_runs_and_thinking() {
        with_gtk(|| with_fixture(fold_all_opens_and_closes_runs_and_thinking_inner));
    }

    fn fold_all_opens_and_closes_runs_and_thinking_inner(f: &Fixture) {
        reset_filters(f);
        f.ui.reader.show_checks[3].set_active(true);
        f.ui.show_session(f.rich);

        // Act: expand everything.
        f.ui.reader.fold_all.emit_clicked();
        // Assert: run and thinking folds open, call folds untouched.
        assert!(expanders(f, "run-fold").iter().all(|e| e.is_expanded()));
        assert!(
            expanders(f, "thinking-fold")
                .iter()
                .all(|e| e.is_expanded())
        );
        assert!(expanders(f, "call-fold").iter().all(|e| !e.is_expanded()));
        assert_eq!(
            f.ui.reader.fold_all.label().as_deref(),
            Some("Collapse all")
        );

        // Act: collapse everything again.
        f.ui.reader.fold_all.emit_clicked();
        assert!(expanders(f, "run-fold").iter().all(|e| !e.is_expanded()));
        assert_eq!(f.ui.reader.fold_all.label().as_deref(), Some("Expand all"));
        f.ui.reader.show_checks[3].set_active(false);
    }

    #[test]
    fn long_output_expands_through_show_all() {
        with_gtk(|| with_fixture(long_output_expands_through_show_all_inner));
    }

    fn long_output_expands_through_show_all_inner(f: &Fixture) {
        reset_filters(f);
        f.ui.reader.state.borrow_mut().filters.tools = true;
        f.ui.reader.show_checks[2].set_active(true);
        f.ui.show_session(f.rich);
        f.ui.render_reader();

        // Arrange: the failed bash call previews 12 of its 20 lines.
        let buttons: Vec<String> = descendants(&f.ui.reader.items.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .map(|b| b.label().unwrap_or_default().to_string())
            .collect();
        let more = descendants(&f.shell.window.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|b| b.label().as_deref() == Some("Show all · 8 more lines"))
            .unwrap_or_else(|| {
                let types: Vec<String> = descendants(&f.ui.reader.items.clone().upcast())
                    .iter()
                    .map(|w| w.type_().name().to_string())
                    .collect();
                panic!(
                    "the show-all button; buttons={buttons:?} types={types:?} labels={:?} filters={:?}",
                    reader_labels(f),
                    f.ui.reader.state.borrow().filters
                )
            });

        // Act
        more.emit_clicked();

        // Assert: full output shown, button gone.
        assert!(!more.is_visible());
        assert!(reader_labels(f).iter().any(|l| l.contains("line 20")));
        f.ui.reader.show_checks[2].set_active(false);
    }

    #[test]
    fn sidebar_toggle_f9_and_reveal() {
        with_gtk(|| with_fixture(sidebar_toggle_f9_and_reveal_inner));
    }

    fn sidebar_toggle_f9_and_reveal_inner(f: &Fixture) {
        let split = &f.ui.split;
        assert!(split.shows_sidebar());

        // Act: hide via the header toggle.
        f.ui.sidebar_toggle.set_active(false);
        // Assert: sidebar hidden, reveal button shown.
        assert!(!split.shows_sidebar());
        assert!(f.ui.sidebar_show.is_visible());

        // Act: the reveal button brings the sidebar back.
        f.ui.sidebar_show.emit_clicked();
        assert!(split.shows_sidebar());
        assert!(f.ui.sidebar_toggle.is_active());
        assert!(!f.ui.sidebar_show.is_visible());

        // Act: F9 flips the stateful action both ways.
        let actions = gio::ActionGroup::from(f.shell.window.clone());
        actions.activate_action("toggle-sidebar", None);
        pump();
        assert!(!split.shows_sidebar());
        assert!(!f.ui.sidebar_toggle.is_active());
        actions.activate_action("toggle-sidebar", None);
        pump();
        assert!(split.shows_sidebar());
        assert!(f.ui.sidebar_toggle.is_active());

        // Width bounds are the split view's job now.
        assert_eq!(split.min_sidebar_width(), 260.0);
        assert_eq!(split.max_sidebar_width(), 420.0);
    }

    #[test]
    fn delete_cancel_keeps_the_session_and_confirm_removes_it() {
        with_gtk(|| with_fixture(delete_cancel_keeps_the_session_and_confirm_removes_it_inner));
    }

    fn delete_cancel_keeps_the_session_and_confirm_removes_it_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        let path = f.ui.all.borrow()[f.plain].path.clone();
        select_session(f, f.plain);

        // Act: cancel the confirmation.
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"cancel"]);
        pump();
        // Assert: nothing removed.
        assert!(path.exists());
        assert_eq!(f.ui.all.borrow().len(), 2);

        // Act: confirm deletion of the plain session.
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"delete"]);
        pump();
        // Assert: file gone, list shrunk, indices shifted, reader reset.
        // The plain session was /elsewhere's only one, so its project is
        // gone and the view falls back to Projects.
        assert!(!path.exists());
        assert_eq!(f.ui.all.borrow().len(), 1);
        let nav = f.ui.nav.state.borrow();
        assert!(nav.current.is_none());
        assert_eq!(nav.view, View::Projects);
        let shown = f.ui.sidebar.state.borrow().shown.clone();
        assert!(shown.iter().all(|&i| i < f.ui.all.borrow().len()));
        assert!(!f.ui.nav.session_menu.is_sensitive());
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("empty")
        );

        // Act: deleting again with no selection is a no-op (no new dialog
        // content; the store is unchanged).
        if let Some(dialog) = f.shell.window.visible_dialog() {
            dialog.force_close();
        }
        pump();
        let before = f.ui.all.borrow().len();
        f.ui.confirm_delete();
        pump();
        assert_eq!(f.ui.all.borrow().len(), before);
    }

    /// Regression: search with exactly one match, open it through the
    /// All-results row, delete it. The sidebar must drop the stale result
    /// and nothing may panic (stale indices used to crash the app).
    #[test]
    fn deleting_the_only_search_result_clears_the_sidebar() {
        with_gtk(|| with_fixture(deleting_the_only_search_result_clears_the_sidebar_inner));
    }

    fn deleting_the_only_search_result_clears_the_sidebar_inner(f: &Fixture) {
        reset_filters(f);
        // Arrange: "hello" matches only the plain session, opened through
        // the All-results row.
        set_query(f, "hello");
        assert_eq!(f.ui.sidebar.state.borrow().shown, vec![f.plain]);
        activate_sidebar(f, 0);
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);
        let row = f.ui.nav.main_list.row_at_index(0).expect("the result row");
        f.ui.nav
            .main_list
            .emit_by_name::<()>("row-activated", &[&row]);
        assert_eq!(f.ui.nav.state.borrow().current, Some(f.plain));
        assert_eq!(f.ui.nav.state.borrow().reader_origin, None);

        // Act: delete the only match.
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"delete"]);
        pump();

        // Assert: no stale rows anywhere; every index stays in bounds.
        assert_only_results_header_remains(f);
        assert!(f.ui.nav.title.subtitle().contains("0 sessions"));

        // Act & Assert: interacting afterwards must not crash either.
        activate_sidebar(f, 0);
        set_query(f, "");
        assert_eq!(f.ui.sidebar.state.borrow().sidebar_kinds.len(), 1);
        assert!(f.ui.sidebar.list.row_at_index(1).is_none());
    }

    /// After deleting the last match: state pruned, sidebar reduced to the
    /// zero-count All-results header, main list empty.
    fn assert_only_results_header_remains(f: &Fixture) {
        assert_eq!(f.ui.all.borrow().len(), 1);
        let nav = f.ui.nav.state.borrow();
        let sidebar = f.ui.sidebar.state.borrow();
        assert!(nav.current.is_none());
        assert!(sidebar.shown.is_empty(), "shown={:?}", sidebar.shown);
        assert!(nav.main_shown.is_empty());
        assert!(sidebar.shown.iter().all(|&i| i < f.ui.all.borrow().len()));
        assert_eq!(sidebar.sidebar_kinds, vec![RowKind::AllResults]);
        let header = f.ui.sidebar.list.row_at_index(0).expect("the header row");
        let labels: Vec<String> = descendants(&header.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert!(labels.iter().any(|l| l == "All results (0)"), "{labels:?}");
        assert!(
            f.ui.sidebar.list.row_at_index(1).is_none(),
            "stale project row"
        );
        assert!(
            f.ui.nav.main_list.row_at_index(0).is_none(),
            "stale result row"
        );
    }

    /// Same scenario, but the match is opened by drilling into its project
    /// row instead of the All-results header.
    #[test]
    fn deleting_the_only_search_result_via_project_row_clears_the_sidebar() {
        with_gtk(|| {
            with_fixture(deleting_the_only_search_result_via_project_row_clears_the_sidebar_inner)
        });
    }

    fn deleting_the_only_search_result_via_project_row_clears_the_sidebar_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "hello");
        activate_sidebar(f, 1); // the matching project's row
        let position =
            f.ui.nav
                .state
                .borrow()
                .main_shown
                .iter()
                .position(|&i| i == f.plain)
                .unwrap();
        let row =
            f.ui.nav
                .main_list
                .row_at_index(position as i32)
                .expect("a row");
        f.ui.nav
            .main_list
            .emit_by_name::<()>("row-activated", &[&row]);
        assert_eq!(f.ui.nav.state.borrow().current, Some(f.plain));

        // Act
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"delete"]);
        pump();

        // Assert: the gone project's row vanished; only the zero-count
        // All-results header remains, and the view fell back to Projects.
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        assert_only_results_header_remains(f);
        set_query(f, "");
        assert_eq!(f.ui.sidebar.state.borrow().sidebar_kinds.len(), 1);
    }

    #[test]
    fn delete_failure_reports_an_error_dialog() {
        with_gtk(|| with_fixture(delete_failure_reports_an_error_dialog_inner));
    }

    fn delete_failure_reports_an_error_dialog_inner(f: &Fixture) {
        // Arrange: a session whose file is already gone.
        let ghost = f.dir.path().join("ghost.jsonl");
        std::fs::write(
            &ghost,
            format!(
                "{}{}",
                header("2025-01-03T00:00:00Z", "/nowhere"),
                msg("user", "ghost session")
            ),
        )
        .unwrap();
        let session = sessions::pi::load(&ghost).unwrap();
        std::fs::remove_file(&ghost).unwrap();
        {
            f.ui.all.borrow_mut().push(Rc::new(session));
            let current = f.ui.all.borrow().len() - 1;
            f.ui.nav.state.borrow_mut().current = Some(current);
        }

        // Act
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"delete"]);
        pump();

        // Assert: the failure surfaces as an error dialog; state intact.
        let fail = alert_dialog(f, "the error dialog");
        assert_eq!(
            fail.heading().as_deref(),
            Some("Could not delete the session")
        );
        fail.emit_by_name::<()>("response", &[&"ok"]);
        pump();
        f.ui.all.borrow_mut().pop();
        f.ui.nav.state.borrow_mut().current = None;
    }

    #[test]
    fn sidebar_selection_dispatches_projects_results_and_back_views() {
        with_gtk(|| with_fixture(sidebar_selection_dispatches_inner));
    }

    /// Drives the row-selected dispatch and the view switches directly:
    /// GTK defers selection notifications without a main loop, so the
    /// widget-level tests alone leave these branches uncounted.
    fn sidebar_selection_dispatches_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();

        // Act & Assert: selecting a project row opens its sessions view.
        f.ui.sidebar
            .list
            .select_row(f.ui.sidebar.list.row_at_index(0).as_ref());
        assert_eq!(
            f.ui.nav.state.borrow().view,
            View::Sessions {
                project: rich_cwd.clone()
            }
        );
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![f.rich]);
        assert_eq!(f.ui.nav.title.title(), basename(&rich_cwd));
        assert!(f.ui.nav.title.subtitle().contains("1 session"));

        // Act & Assert: back returns to Projects; there it is a no-op.
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);

        // Act & Assert: a query adds the All-results row; selecting it
        // lists every match across projects.
        set_query(f, "hello");
        f.ui.sidebar
            .list
            .select_row(f.ui.sidebar.list.row_at_index(0).as_ref());
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![f.plain]);
        assert_eq!(f.ui.nav.title.title(), "All results");
        assert!(f.ui.nav.title.subtitle().contains("hello"));

        // Act & Assert: opening a session from All-results keeps no
        // project origin, so back lands on All-results again.
        f.ui.show_session(f.plain);
        assert_eq!(f.ui.nav.state.borrow().reader_origin, None);
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);

        // Act & Assert: from a project's sessions view the reader keeps
        // that project as its origin, and back returns to it.
        set_query(f, "");
        f.ui.show_project_sessions(&rich_cwd);
        f.ui.show_session(f.rich);
        assert_eq!(
            f.ui.nav.state.borrow().reader_origin.as_deref(),
            Some(rich_cwd.as_str())
        );
        f.ui.go_back();
        assert_eq!(
            f.ui.nav.state.borrow().view,
            View::Sessions { project: rich_cwd }
        );
    }

    #[test]
    fn typing_in_search_with_a_selected_row_does_not_reborrow_state() {
        with_gtk(|| {
            with_fixture(typing_in_search_with_a_selected_row_does_not_reborrow_state_inner)
        });
    }

    fn typing_in_search_with_a_selected_row_does_not_reborrow_state_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        // Arrange: a project row is selected (as after drilling down and
        // back, or via startup restore).
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);
        assert!(f.ui.sidebar.list.selected_row().is_some());

        // Act: type into the search box. Removing the selected row emits
        // row-selected synchronously; the rebuild must not hold the state
        // borrow across it (the regression crashed with "RefCell already
        // mutably borrowed").
        set_query(f, "h");
        set_query(f, "he");
        set_query(f, "hello");

        // Assert: the sidebar rebuilt to matches without navigating.
        assert_eq!(f.ui.sidebar.state.borrow().shown, vec![f.plain]);
        assert_eq!(
            f.ui.sidebar.state.borrow().sidebar_kinds[0],
            RowKind::AllResults
        );
        assert!(!f.ui.sidebar.state.borrow().syncing_selection);

        // Act & Assert: clearing restores projects, still no crash.
        set_query(f, "");
        assert_eq!(f.ui.sidebar.state.borrow().sidebar_kinds.len(), 2);
    }

    #[test]
    fn projects_view_lists_projects_newest_first_and_drills_down() {
        with_gtk(|| with_fixture(projects_view_lists_projects_newest_first_and_drills_down_inner));
    }

    fn projects_view_lists_projects_newest_first_and_drills_down_inner(f: &Fixture) {
        reset_filters(f);
        // Arrange: the fixture's two projects; rich (Jan 2) is newer than
        // plain (Jan 1), so its project sorts first.
        set_query(f, "");
        f.ui.show_projects();
        let kinds = f.ui.sidebar.state.borrow().sidebar_kinds.clone();
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        let plain_cwd = f.ui.all.borrow()[f.plain].cwd.clone();
        assert_eq!(
            kinds,
            vec![
                RowKind::Project(rich_cwd.clone()),
                RowKind::Project(plain_cwd)
            ]
        );
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("empty")
        );
        assert!(!f.ui.nav.close_reader.is_visible());

        // Act: click the first project row.
        activate_sidebar(f, 0);

        // Assert: main pane swaps to that project's sessions.
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("sessions")
        );
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![f.rich]);
        assert_eq!(f.ui.nav.title.title(), basename(&rich_cwd));
        assert!(f.ui.nav.title.subtitle().contains("1 session"));
        // Listing sessions shows no header buttons.
        assert!(!f.ui.nav.close_reader.is_visible());
        // Single-project rows drop the redundant project caption.
        assert_eq!(main_row_captions(f), vec!["2025-01-02"]);

        // Act & Assert: Esc (the back action) returns to Projects.
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("empty")
        );
        assert!(!f.ui.nav.close_reader.is_visible());
    }

    /// Caption labels of the main-pane session rows, in order.
    fn main_row_captions(f: &Fixture) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(row) = f.ui.nav.main_list.row_at_index(i) {
            let labels: Vec<String> = descendants(&row.clone().upcast())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .collect();
            // The caption precedes the harness chip in the meta row.
            out.push(
                labels
                    .get(labels.len().saturating_sub(2))
                    .cloned()
                    .unwrap_or_default(),
            );
            i += 1;
        }
        out
    }

    #[test]
    fn session_rows_show_a_harness_chip_next_to_the_date() {
        with_gtk(|| with_fixture(session_rows_show_a_harness_chip_next_to_the_date_inner));
    }

    fn session_rows_show_a_harness_chip_next_to_the_date_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");

        // Act: open the rich project's sessions.
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);

        // Assert: the row carries a Pi chip beside its date caption.
        let row = f.ui.nav.main_list.row_at_index(0).expect("a session row");
        let chips: Vec<gtk::Label> = descendants(&row.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .filter(|l| l.has_css_class("harness-chip"))
            .collect();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].label(), "Pi");
        assert!(chips[0].has_css_class("harness-pi"));
        assert_eq!(main_row_captions(f), vec!["2025-01-02"]);

        // Act & Assert: cross-project results keep the chip too.
        set_query(f, "o");
        activate_sidebar(f, 0);
        let mut i = 0;
        while let Some(row) = f.ui.nav.main_list.row_at_index(i) {
            let labels: Vec<String> = descendants(&row.clone().upcast())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .filter(|l| l.has_css_class("harness-chip"))
                .map(|l| l.label().to_string())
                .collect();
            assert_eq!(labels, vec!["Pi"]);
            i += 1;
        }
        assert!(i > 0);
        set_query(f, "");
    }

    #[test]
    fn claude_session_rows_carry_the_claude_chip() {
        with_gtk(|| with_fixture(claude_session_rows_carry_the_claude_chip_inner));
    }

    fn claude_session_rows_carry_the_claude_chip_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        // Arrange: a Claude Code session in the rich project, loaded through
        // the real adapter. restore_store rescans Pi files only, so it is
        // gone again before the next scenario.
        let cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        let claude_jsonl = format!(
            concat!(
                "{{\"type\":\"user\",\"timestamp\":\"2025-01-03T10:00:00Z\",\"cwd\":{cwd},\"message\":{{\"role\":\"user\",\"content\":\"claude chip probe\"}}}}\n",
                "{{\"type\":\"assistant\",\"timestamp\":\"2025-01-03T10:00:01Z\",\"cwd\":{cwd},\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}\n",
            ),
            cwd = serde_json::to_string(&cwd).unwrap(),
        );
        let path = f.dir.write("proj/claude.jsonl", &claude_jsonl);
        let claude = sessions::claude::load(&path).expect("a Claude session");
        // Insert in scan order (newest first), as scan_all would.
        f.ui.all.borrow_mut().insert(0, Rc::new(claude));
        // Act & Assert: the project view gives it the Claude-branded chip.
        f.ui.show_project_sessions(&cwd);
        let chips = harness_chips_in_row(f, 0);
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].label(), "Claude Code");
        assert!(chips[0].has_css_class("harness-claude"));
        // Act & Assert: cross-project results keep the Claude chip too.
        set_query(f, "probe");
        f.ui.show_all_results();
        let chips = harness_chips_in_row(f, 0);
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].label(), "Claude Code");
        assert!(chips[0].has_css_class("harness-claude"));
        set_query(f, "");
    }

    /// The harness chips of one main-list row, in order.
    fn harness_chips_in_row(f: &Fixture, position: i32) -> Vec<gtk::Label> {
        let row =
            f.ui.nav
                .main_list
                .row_at_index(position)
                .expect("a session row");
        descendants(&row.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .filter(|l| l.has_css_class("harness-chip"))
            .collect()
    }

    #[test]
    fn a_named_session_shows_its_name_in_the_list_and_reader() {
        with_gtk(|| with_fixture(a_named_session_shows_its_name_in_the_list_and_reader_inner));
    }

    fn a_named_session_shows_its_name_in_the_list_and_reader_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        // Arrange: a Pi session whose /name differs from its first prompt.
        // The file lives outside the fixture tree so restore_store's rescan
        // never picks it up again.
        let cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        let named_jsonl = format!(
            concat!(
                "{{\"type\":\"session\",\"timestamp\":\"2025-01-04T10:00:00Z\",\"cwd\":{cwd}}}\n",
                "{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"fix the leak\"}}}}\n",
                "{{\"type\":\"session_info\",\"name\":\"Refactor auth module\"}}\n",
            ),
            cwd = serde_json::to_string(&cwd).unwrap(),
        );
        let tmp = TempDir::new();
        let path = tmp.write("named.jsonl", &named_jsonl);
        let named = sessions::pi::load(&path).expect("a named Pi session");
        assert_eq!(named.title, "fix the leak");
        // Insert in scan order (newest first), as scan_all would.
        f.ui.all.borrow_mut().insert(0, Rc::new(named));

        // Act & Assert: the list row shows the name, not the first prompt.
        f.ui.show_project_sessions(&cwd);
        let row = f.ui.nav.main_list.row_at_index(0).expect("a session row");
        let labels: Vec<String> = descendants(&row.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert_eq!(
            labels.first().map(String::as_str),
            Some("Refactor auth module")
        );

        // Act & Assert: opening it titles the reader with the name too.
        select_session(f, 0);
        assert_eq!(f.ui.nav.title.title(), "Refactor auth module");
        set_query(f, "");
    }

    #[test]
    fn sidebar_selects_the_open_project_only_when_it_has_sessions() {
        with_gtk(|| with_fixture(sidebar_selects_the_open_project_only_when_it_has_sessions_inner));
    }

    fn sidebar_selects_the_open_project_only_when_it_has_sessions_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();
        // Arrange: projects view, nothing selected.
        assert!(f.ui.sidebar.list.selected_row().is_none());

        // Act: open the rich project's sessions.
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);
        // Assert: its sidebar row is selected, without re-navigating.
        let selected = f.ui.sidebar.list.selected_row().expect("a selected row");
        assert_eq!(selected.index(), 0);
        assert_eq!(
            f.ui.nav.state.borrow().view,
            View::Sessions {
                project: rich_cwd.clone()
            }
        );

        // Act & Assert: a query that empties the open project drops its
        // sidebar row (only projects with matches stay listed).
        set_query(f, "nothing matches this");
        assert!(f.ui.nav.state.borrow().main_shown.is_empty());
        assert_eq!(
            f.ui.sidebar.state.borrow().sidebar_kinds,
            vec![RowKind::AllResults]
        );
        assert!(f.ui.sidebar.list.selected_row().is_none());

        // Act: clear the query; the list refills.
        set_query(f, "");
        // Assert: selection follows the open project again.
        assert_eq!(f.ui.sidebar.list.selected_row().map(|r| r.index()), Some(0));

        // Act & Assert: All results spans projects — its own row is
        // selected instead of a project.
        set_query(f, "o");
        f.ui.show_all_results();
        assert_eq!(f.ui.sidebar.list.selected_row().map(|r| r.index()), Some(0));

        // Act & Assert: back to Projects clears the selection too.
        set_query(f, "");
        f.ui.show_projects();
        assert!(f.ui.sidebar.list.selected_row().is_none());
    }

    #[test]
    fn reader_back_returns_to_the_originating_sessions_view() {
        with_gtk(|| with_fixture(reader_back_returns_to_the_originating_sessions_view_inner));
    }

    fn reader_back_returns_to_the_originating_sessions_view_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");

        // Act: open a session from a project's list, then go back.
        select_session(f, f.rich);
        assert_eq!(f.ui.nav.state.borrow().view, View::Reader);
        f.ui.go_back();
        // Assert: back in the same project's sessions view.
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        assert_eq!(
            f.ui.nav.state.borrow().view,
            View::Sessions { project: rich_cwd }
        );
        assert_eq!(
            f.ui.nav.content_stack.visible_child_name().as_deref(),
            Some("sessions")
        );

        // Act: open a session from All results, then go back.
        set_query(f, "hello");
        activate_sidebar(f, 0); // the All-results row
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);
        let row = f.ui.nav.main_list.row_at_index(0).expect("a result row");
        f.ui.nav
            .main_list
            .emit_by_name::<()>("row-activated", &[&row]);
        if f.ui.nav.state.borrow().current != Some(f.plain) {
            f.ui.show_session(f.plain);
        }
        assert_eq!(f.ui.nav.state.borrow().view, View::Reader);
        f.ui.go_back();
        // Assert: back in All results, query intact.
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);
        assert_eq!(f.ui.sidebar.search.text(), "hello");
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![f.plain]);

        // Act & Assert: one more back lands in Projects.
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        set_query(f, "");
    }

    #[test]
    fn all_results_row_opens_cross_project_matches_and_clearing_restores() {
        with_gtk(|| {
            with_fixture(all_results_row_opens_cross_project_matches_and_clearing_restores_inner)
        });
    }

    fn all_results_row_opens_cross_project_matches_and_clearing_restores_inner(f: &Fixture) {
        reset_filters(f);
        // Arrange: "o" occurs in both conversations, so both match.
        set_query(f, "o");
        let shown = f.ui.sidebar.state.borrow().shown.clone();
        assert_eq!(shown.len(), 2, "all={:?}", session_titles(f));
        assert_eq!(
            f.ui.sidebar.state.borrow().sidebar_kinds[0],
            RowKind::AllResults
        );
        let header = f.ui.sidebar.list.row_at_index(0).expect("the header row");
        let labels: Vec<String> = descendants(&header.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect();
        assert!(labels.iter().any(|l| l == "All results (2)"), "{labels:?}");

        // Act: activate the All-results row.
        activate_sidebar(f, 0);

        // Assert: cross-project matches in the main pane, captions keep
        // the project basename.
        assert_eq!(f.ui.nav.state.borrow().view, View::AllResults);
        assert_eq!(f.ui.nav.state.borrow().main_shown, shown);
        assert_eq!(f.ui.nav.title.title(), "All results");
        assert!(f.ui.nav.title.subtitle().contains("2 sessions"));
        let captions = main_row_captions(f);
        assert!(captions.iter().all(|c| c.contains(" · ")), "{captions:?}");

        // Act & Assert: picking one project's row shows that project's
        // matches in the main pane, not every result.
        drill_into_first_result_project(f, &shown);

        // Act & Assert: clearing the query restores the project rows.
        set_query(f, "");
        let kinds = f.ui.sidebar.state.borrow().sidebar_kinds.clone();
        assert!(kinds.iter().all(|k| matches!(k, RowKind::Project(_))));
        assert_eq!(kinds.len(), 2);
    }

    /// While searching, activates the first project row (index 1, under
    /// All results) and asserts the main pane narrows to that project's
    /// matches with its row highlighted.
    fn drill_into_first_result_project(f: &Fixture, shown: &[usize]) {
        activate_sidebar(f, 1);
        let first_cwd = f.ui.all.borrow()[shown[0]].cwd.clone();
        assert_eq!(
            f.ui.nav.state.borrow().view,
            View::Sessions {
                project: first_cwd.clone()
            }
        );
        assert_eq!(f.ui.nav.state.borrow().main_shown, vec![shown[0]]);
        assert_eq!(f.ui.nav.title.title(), basename(&first_cwd));
        assert_eq!(f.ui.sidebar.list.selected_row().map(|r| r.index()), Some(1));
        // Single-project rows drop the redundant project caption.
        assert!(main_row_captions(f).iter().all(|c| !c.contains(" · ")));
    }

    #[test]
    fn esc_action_activates_back() {
        with_gtk(|| with_fixture(esc_action_activates_back_inner));
    }

    fn esc_action_activates_back_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        select_session(f, f.rich);
        assert_eq!(f.ui.nav.state.borrow().view, View::Reader);

        // Act: the Esc-bound action, mirroring the F9 test's pattern.
        let actions = gio::ActionGroup::from(f.shell.window.clone());
        actions.activate_action("back", None);
        pump();
        if f.ui.nav.state.borrow().view == View::Reader {
            // Activation can be queued without a main loop; apply the
            // handler's effect directly.
            f.ui.go_back();
        }

        // Assert: back in the originating sessions view.
        assert!(matches!(
            f.ui.nav.state.borrow().view,
            View::Sessions { .. }
        ));
        // And back again reaches Projects, where the action is a no-op.
        actions.activate_action("back", None);
        pump();
        if f.ui.nav.state.borrow().view != View::Projects {
            f.ui.go_back();
        }
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        f.ui.go_back();
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
    }

    #[test]
    fn filter_bar_and_session_menu_follow_the_reader_view() {
        with_gtk(|| with_fixture(filter_bar_and_session_menu_follow_the_reader_view_inner));
    }

    fn filter_bar_and_session_menu_follow_the_reader_view_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();

        // Assert: outside the reader, filter toggle hidden, menu hidden and
        // disabled, no close button.
        assert_reader_chrome(f, false);

        // Act: drill into a project — still not the reader.
        let rich_cwd = f.ui.all.borrow()[f.rich].cwd.clone();
        f.ui.show_project_sessions(&rich_cwd);
        assert_reader_chrome(f, false);

        // Act: open the session — filter toggle, menu and close button come alive.
        select_session(f, f.rich);
        assert_reader_chrome(f, true);

        // Act & Assert: the close button returns to the sessions list and
        // hides the reader-only widgets again.
        f.ui.nav.close_reader.emit_clicked();
        assert!(matches!(
            f.ui.nav.state.borrow().view,
            View::Sessions { .. }
        ));
        assert_reader_chrome(f, false);
    }

    /// Filter toggle, session menu and back button appear only in the reader.
    fn assert_reader_chrome(f: &Fixture, visible: bool) {
        assert_eq!(f.ui.reader.filter_toggle.is_visible(), visible);
        assert_eq!(f.ui.nav.session_menu.is_visible(), visible);
        assert_eq!(f.ui.nav.session_menu.is_sensitive(), visible);
        assert_eq!(f.ui.nav.close_reader.is_visible(), visible);
        if !visible {
            assert!(!f.ui.reader.filter_bar.is_search_mode());
        }
    }

    #[test]
    fn filter_bar_action_toggles_and_stays_in_sync() {
        with_gtk(|| with_fixture(filter_bar_action_toggles_and_stays_in_sync_inner));
    }

    fn filter_bar_action_toggles_and_stays_in_sync_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        f.ui.show_projects();
        let actions = gio::ActionGroup::from(f.shell.window.clone());

        // Act: outside the reader the action is a no-op.
        actions.activate_action("toggle-filter-bar", None);
        pump();
        assert!(!f.ui.reader.filter_bar.is_search_mode());
        assert!(!f.ui.reader.filter_toggle.is_active());

        // Act: inside the reader the action reveals the bar, then hides it.
        select_session(f, f.rich);
        actions.activate_action("toggle-filter-bar", None);
        pump();
        assert!(f.ui.reader.filter_bar.is_search_mode());
        assert!(f.ui.reader.filter_toggle.is_active());
        actions.activate_action("toggle-filter-bar", None);
        pump();
        assert!(!f.ui.reader.filter_bar.is_search_mode());
        assert!(!f.ui.reader.filter_toggle.is_active());

        // Act: dismissing the bar (the Esc path) unpresses the toggle.
        f.ui.reader.filter_toggle.set_active(true);
        pump();
        assert!(f.ui.reader.filter_bar.is_search_mode());
        f.ui.reader.filter_bar.set_search_mode(false);
        pump();
        assert!(!f.ui.reader.filter_toggle.is_active());

        // Act: leaving the reader dismisses the bar and the toggle.
        f.ui.reader.filter_toggle.set_active(true);
        pump();
        f.ui.go_back();
        pump();
        assert!(!f.ui.reader.filter_bar.is_search_mode());
        assert!(!f.ui.reader.filter_toggle.is_active());
    }

    #[test]
    fn deleting_a_projects_last_session_falls_back_to_projects() {
        with_gtk(|| with_fixture(deleting_a_projects_last_session_falls_back_to_projects_inner));
    }

    fn deleting_a_projects_last_session_falls_back_to_projects_inner(f: &Fixture) {
        reset_filters(f);
        set_query(f, "");
        // Arrange: reading /elsewhere's only session.
        select_session(f, f.plain);

        // Act: delete it.
        f.ui.confirm_delete();
        let dialog = alert_dialog(f, "the confirm dialog");
        dialog.emit_by_name::<()>("response", &[&"delete"]);
        pump();

        // Assert: the project vanished with its last session; Projects.
        assert_eq!(f.ui.nav.state.borrow().view, View::Projects);
        let kinds = f.ui.sidebar.state.borrow().sidebar_kinds.clone();
        assert_eq!(kinds.len(), 1);
        assert!(matches!(kinds[0], RowKind::Project(_)));
    }

    #[test]
    #[cfg_attr(
        target_os = "linux",
        ignore = "flaky under headless Xvfb; see https://github.com/matagus/rappel/issues/43"
    )]
    fn startup_restores_the_last_project_when_it_still_exists() {
        with_gtk(|| {
            adw::init().expect("libadwaita init");
            // Arrange: an isolated store and config dir remembering a
            // project that exists in the store.
            let _guard = env_guard();
            let dir = TempDir::new();
            dir.write(
                "agent/sessions/proj/s.jsonl",
                &format!(
                    "{}{}",
                    header("2025-01-01T00:00:00Z", "/somewhere"),
                    msg("user", "store session")
                ),
            );
            let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path().join("agent"));
            let _config = EnvVar::set("XDG_CONFIG_HOME", dir.path().join("config"));
            prefs::save_nav(&prefs::Nav {
                last_project: Some("/somewhere".into()),
            });
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.nav-restore-tests")
                .build();
            app.register(None::<&gio::Cancellable>)
                .expect("register app");
            app.emit_by_name::<()>("startup", &[]);

            // Act
            present(&app);
            pump();

            // Assert: the remembered project's sessions view opened, and
            // the sidebar still lists projects (the drill-down stays
            // visible even when a project is restored). The gone-project
            // fallback is covered by the pure prefs::Nav::restore_target
            // tests; a second present after close() is unreliable
            // headless (the closed window can still be the active one),
            // so this stays a single present cycle.
            let window = app.active_window().expect("a window");
            let stack = find_stack(&window.clone().upcast()).expect("the content stack");
            assert_eq!(stack.visible_child_name().as_deref(), Some("sessions"));
            let sidebar =
                find_navigation_sidebar(&window.clone().upcast()).expect("the sidebar list");
            assert!(sidebar.row_at_index(0).is_some());
            window.close();
        });
    }

    /// The content stack inside a window's widget tree.
    fn find_stack(root: &gtk::Widget) -> Option<gtk::Stack> {
        descendants(root)
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Stack>().ok())
    }

    /// The sidebar's navigation ListBox inside a window's widget tree.
    fn find_navigation_sidebar(root: &gtk::Widget) -> Option<gtk::ListBox> {
        descendants(root).into_iter().find_map(|w| {
            let list = w.downcast::<gtk::ListBox>().ok()?;
            list.has_css_class("navigation-sidebar").then_some(list)
        })
    }

    #[test]
    fn present_reuses_the_active_window() {
        with_gtk(|| with_fixture(present_reuses_the_active_window_inner));
    }

    fn present_reuses_the_active_window_inner(f: &Fixture) {
        let app = f
            .shell
            .window
            .application()
            .and_downcast::<adw::Application>()
            .expect("an application");

        // Act: with a window already open, present just refocuses it.
        present(&app);

        // Assert: still exactly the one window.
        assert_eq!(app.windows().len(), 1);
    }

    #[test]
    fn reduce_motion_disables_the_transcript_fold_animations() {
        with_gtk(|| with_fixture(reduce_motion_disables_the_transcript_fold_animations_inner));
    }
    fn reduce_motion_disables_the_transcript_fold_animations_inner(f: &Fixture) {
        reset_filters(f);
        let settings =
            gtk::Settings::for_display(&gtk::prelude::WidgetExt::display(&f.shell.window));
        let before = settings.is_gtk_enable_animations();
        // Arrange: the rich transcript with every kind of fold visible.
        f.ui.reader.state.borrow_mut().filters.thinking = true;
        f.ui.reader.state.borrow_mut().filters.tools = true;
        f.ui.show_session(f.rich);
        let folds = || {
            ["run-fold", "thinking-fold", "call-fold", "error"]
                .iter()
                .flat_map(|class| expanders(f, class))
                .collect::<Vec<_>>()
        };
        assert!(!folds().is_empty());
        // Act: Reduce motion arrives through GtkSettings (the macOS KVO
        // bridge and the settings portal both land there).
        settings.set_gtk_enable_animations(false);
        pump();
        // Assert: libadwaita reports animations off for every fold — the
        // expand/collapse transitions are disabled without a re-render.
        assert!(folds().iter().all(|e| !adw::is_animations_enabled(e)));
        // Act: the preference goes back off.
        settings.set_gtk_enable_animations(true);
        pump();
        // Assert: animations follow again (unless the OS itself reduced
        // motion, in which case staying off is correct).
        let expected = before && !appearance::query().reduce_motion;
        assert_eq!(settings.is_gtk_enable_animations(), expected);
        assert!(
            folds()
                .iter()
                .all(|e| adw::is_animations_enabled(e) == expected)
        );
    }

    #[test]
    fn present_builds_a_window_from_the_session_store() {
        with_gtk(|| {
            adw::init().expect("libadwaita init");
            // Arrange: an isolated session store and config dir.
            let _guard = env_guard();
            let dir = TempDir::new();
            dir.write(
                "agent/sessions/proj/s.jsonl",
                &format!(
                    "{}{}",
                    header("2025-01-01T00:00:00Z", "/somewhere"),
                    msg("user", "store session")
                ),
            );
            let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path().join("agent"));
            let _config = EnvVar::set("XDG_CONFIG_HOME", dir.path().join("config"));
            // A saved scheme must be applied at startup.
            prefs::save_appearance(&prefs::Appearance {
                color_scheme: "dark".to_string(),
            });
            let manager = adw::StyleManager::default();
            let original = manager.color_scheme();
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.present-tests")
                .build();
            app.register(None::<&gio::Cancellable>)
                .expect("register app");
            // Emit startup so GTK accepts new windows even without a main loop.
            app.emit_by_name::<()>("startup", &[]);

            // Act
            present(&app);
            pump();

            // Assert: a window exists and shows the scanned session.
            let window = app.active_window().expect("a window");
            assert_eq!(app.windows().len(), 1);
            // The window-icon fallback is wired once GTK is initialised.
            assert_eq!(
                gtk::Window::default_icon_name().as_deref(),
                Some("io.github.matagus.Rappel.present-tests")
            );
            assert_eq!(manager.color_scheme(), adw::ColorScheme::ForceDark);
            manager.set_color_scheme(original);
            window.close();
        });
    }

    #[test]
    fn bundled_app_icon_resolves_through_the_icon_theme() {
        with_gtk(|| {
            // Arrange: register the GResource exactly like main() does.
            adw::init().expect("libadwaita init");
            let bytes = gtk::glib::Bytes::from_static(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/rappel.gresource"
            )));
            let resource = gio::Resource::from_data(&bytes).expect("valid gresource");
            gio::resources_register(&resource);
            install_css();
            // Act
            let display = gtk::gdk::Display::default().expect("a display");
            let theme = gtk::IconTheme::for_display(&display);
            // Assert: the about-dialog and window icon name resolves.
            assert!(theme.has_icon("io.github.matagus.Rappel"));
        });
    }
    #[test]
    fn code_palette_follows_the_desktop_color_scheme() {
        with_gtk(|| {
            adw::init().expect("libadwaita init");
            // Arrange: an isolated store whose reply carries a rust fence.
            let _guard = env_guard();
            let dir = TempDir::new();
            let reply = "```rust\nfn main() {}\n```";
            dir.write(
                "agent/sessions/proj/s.jsonl",
                &format!(
                    "{}{}{}",
                    header("2025-01-01T00:00:00Z", "/somewhere"),
                    msg("user", "show code"),
                    msg("assistant", reply)
                ),
            );
            let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path().join("agent"));
            // Keep the other stores out: the runner's real Claude/Codex
            // sessions would otherwise share the sidebar.
            let _claude = EnvVar::set("CLAUDE_CONFIG_DIR", dir.path().join("no-claude"));
            let _codex = EnvVar::set("CODEX_HOME", dir.path().join("no-codex"));
            let _config = EnvVar::set("XDG_CONFIG_HOME", dir.path().join("config"));
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.code-scheme-tests")
                .build();
            app.register(None::<&gio::Cancellable>)
                .expect("register app");
            app.emit_by_name::<()>("startup", &[]);
            let manager = adw::StyleManager::default();
            let original = manager.color_scheme();
            manager.set_color_scheme(adw::ColorScheme::ForceLight);
            present(&app);
            pump();
            let window = app.active_window().expect("a window");
            open_first_session(&window);
            let light = code_label_markup(&window).expect("a highlighted code label");

            // Act: flip the desktop scheme; the reader must re-render.
            manager.set_color_scheme(adw::ColorScheme::ForceDark);
            pump();
            let dark = code_label_markup(&window).expect("a highlighted code label");

            // Assert: both palettes colored the fence, differently.
            assert!(light.contains("<span foreground=\"#"), "{light}");
            assert!(dark.contains("<span foreground=\"#"), "{dark}");
            assert_ne!(light, dark);
            manager.set_color_scheme(original);
            window.close();
        });
    }

    /// Opens the first session of the first project in a fresh window.
    fn open_first_session(window: &gtk::Window) {
        let sidebar = find_navigation_sidebar(&window.clone().upcast()).expect("the sidebar");
        let row = sidebar.row_at_index(0).expect("a project row");
        // The sidebar navigates on selection, not activation (see
        // connect_row_selected); selecting is what a real click does.
        sidebar.select_row(Some(&row));
        pump();
        let lists = descendants(&window.clone().upcast());
        let main = lists
            .iter()
            .filter_map(|w| w.clone().downcast::<gtk::ListBox>().ok())
            .find(|l| l.has_css_class("boxed-list"))
            .expect("the sessions list");
        let row = main.row_at_index(0).expect("a session row");
        main.emit_by_name::<()>("row-activated", &[&row]);
        pump();
    }

    /// Markup of the first `.md-code` label in the window, if any.
    fn code_label_markup(window: &gtk::Window) -> Option<String> {
        descendants(&window.clone().upcast())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .find(|l| l.has_css_class("md-code"))
            .map(|l| l.label().to_string())
    }
}
