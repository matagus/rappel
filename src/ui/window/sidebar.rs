//! The sidebar: project/search rows and navigation between views.

use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use rappel::sessions;

use crate::prefs;

use super::widgets::clear_list_box;
use super::{RowKind, Ui, View};

pub(super) fn build_sidebar() -> (
    adw::ToolbarView,
    gtk::ToggleButton,
    gtk::SearchEntry,
    gtk::ListBox,
    gtk::ListBox,
) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search conversations")
        .hexpand(true)
        .build();
    let controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    controls.append(&search);

    let list = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    let sidebar_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar_box.append(&controls);
    sidebar_box.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build(),
    );
    // Prompt jump list: filled when a session opens.
    let jumps = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .selection_mode(gtk::SelectionMode::None)
        .build();
    // / Hidden until filled: vexpand would steal sidebar height.
    let jump_scroll = gtk::ScrolledWindow::builder()
        .child(&jumps)
        .vexpand(true)
        .visible(false)
        .build();
    sidebar_box.append(&jump_scroll);
    // The collapse toggle lives beside the sidebar it controls; the
    // HIG sidebar icon (bundled, as some themes lack it).
    let sidebar_toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Hide the session list (F9)")
        .active(true)
        .build();
    let sidebar_header = adw::HeaderBar::new();
    // No title here: without this the bar falls back to the window
    // title, duplicating the app name already shown in the content header.
    sidebar_header.set_show_title(false);
    // Flat so the bar blends into the split view's sidebar background.
    sidebar_header.add_css_class("flat");
    sidebar_header.pack_end(&sidebar_toggle);
    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_box));
    (sidebar_toolbar, sidebar_toggle, search, list, jumps)
}

pub(super) fn build_sessions_view() -> (gtk::ListBox, gtk::ScrolledWindow) {
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    // The standard boxed-list measure: centered and capped on wide windows.
    let clamp = adw::Clamp::builder().maximum_size(600).child(&list).build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    (list, scroll)
}

impl Ui {
    pub(super) fn refresh_list(&self) {
        let query = self.sidebar.search.text().to_string();
        let searching = !query.trim().is_empty();
        // Row removal emits row-selected synchronously; compute before borrowing.
        let (shown, summaries, kinds) = self.sidebar_rows(&query, searching);
        // Rebuild fires selection notifications that must not navigate.
        self.sidebar.state.borrow_mut().syncing_selection = true;
        clear_list_box(&self.sidebar.list);
        self.append_sidebar_rows(&shown, &summaries, searching);
        {
            let mut sidebar = self.sidebar.state.borrow_mut();
            sidebar.shown = shown;
            sidebar.sidebar_kinds = kinds;
            sidebar.syncing_selection = false;
        }
        self.refresh_main_list();
        self.sync_sidebar_selection();
    }

    /// Matched indices, one summary per project and the sidebar row kinds,
    /// computed once from borrows — listing never clones whole sessions.
    pub(super) fn sidebar_rows(
        &self,
        query: &str,
        searching: bool,
    ) -> (Vec<usize>, Vec<sessions::ProjectSummary>, Vec<RowKind>) {
        let all = self.all.borrow();
        let shown: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, s)| s.matches(query))
            .map(|(i, _)| i)
            .collect();
        let summaries = sessions::project_summaries(shown.iter().map(|&i| all[i].as_ref()));
        let mut kinds = Vec::new();
        if searching {
            kinds.push(RowKind::AllResults);
        }
        kinds.extend(summaries.iter().map(|s| RowKind::Project(s.cwd.clone())));
        (shown, summaries, kinds)
    }

    pub(super) fn append_sidebar_rows(
        &self,
        shown: &[usize],
        summaries: &[sessions::ProjectSummary],
        searching: bool,
    ) {
        if searching {
            self.sidebar.list.append(&all_results_row(shown.len()));
        }
        for summary in summaries {
            self.sidebar.list.append(&project_row(summary, searching));
        }
    }

    pub(super) fn sync_sidebar_selection(&self) {
        let target = self.selected_sidebar_index();
        let row = target.and_then(|i| self.sidebar.list.row_at_index(i as i32));
        if self.sidebar.list.selected_row().as_ref() == row.as_ref() {
            return;
        }
        self.sidebar.state.borrow_mut().syncing_selection = true;
        self.sidebar.list.select_row(row.as_ref());
        self.sidebar.state.borrow_mut().syncing_selection = false;
    }

    /// The sidebar row that should be selected for the current view.
    /// Borrows the sidebar and the navigation side by side, read-only.
    pub(super) fn selected_sidebar_index(&self) -> Option<usize> {
        let sidebar = self.sidebar.state.borrow();
        let nav = self.nav.state.borrow();
        match &nav.view {
            View::Sessions { project } if !nav.main_shown.is_empty() => sidebar
                .sidebar_kinds
                .iter()
                .position(|k| matches!(k, RowKind::Project(p) if p == project)),
            View::AllResults => sidebar
                .sidebar_kinds
                .iter()
                .position(|k| *k == RowKind::AllResults),
            _ => None,
        }
    }

    pub(super) fn refresh_main_list(&self) {
        let query = self.sidebar.search.text().to_string();
        let mut nav = self.nav.state.borrow_mut();
        let (project, with_project) = match &nav.view {
            View::Sessions { project } => (Some(project.clone()), false),
            View::AllResults => (None, true),
            // Projects/Reader show no session list; drop any rows left
            // over from a previous sessions view so hidden pages never
            // keep stale results.
            _ => {
                nav.main_shown.clear();
                clear_list_box(&self.nav.main_list);
                return;
            }
        };
        let all = self.all.borrow();
        nav.main_shown = all
            .iter()
            .enumerate()
            .filter(|(_, s)| project.as_ref().is_none_or(|p| &s.cwd == p) && s.matches(&query))
            .map(|(i, _)| i)
            .collect();
        clear_list_box(&self.nav.main_list);
        for &i in &nav.main_shown {
            self.nav
                .main_list
                .append(&session_row(&all[i], with_project));
        }
        let empty = nav.main_shown.is_empty();
        drop(nav);
        drop(all);
        self.show_sessions_page(empty);
        self.sync_sidebar_selection();
    }

    /// Swaps the main pane between the sessions list and the no-results
    /// page. The header must follow what the pane actually shows: a stale
    /// project title over "No results" would point at a hidden project.
    fn show_sessions_page(&self, empty: bool) {
        if empty {
            self.nav.title.set_title("No results");
            // Keep the count visible even when empty, so the header still
            // reports how many sessions match ("0 sessions").
            self.nav
                .title
                .set_subtitle(&format!("“{}” · 0 sessions", self.sidebar.search.text()));
            self.nav.content_stack.set_visible_child_name("no-results");
        } else {
            self.update_sessions_title();
            self.nav.content_stack.set_visible_child_name("sessions");
        }
    }

    /// Title and subtitle of the sessions view, derived from the current
    /// view so refreshes always restore the right heading.
    pub(super) fn update_sessions_title(&self) {
        {
            let nav = self.nav.state.borrow();
            match &nav.view {
                View::Sessions { project } => self.nav.title.set_title(&basename(project)),
                View::AllResults => self.nav.title.set_title("All results"),
                _ => return,
            }
        }
        self.update_sessions_subtitle();
    }

    pub(super) fn show_projects(&self) {
        {
            let mut nav = self.nav.state.borrow_mut();
            nav.view = View::Projects;
            nav.current = None;
            nav.reader_origin = None;
            nav.main_shown.clear();
        }
        prefs::save_nav(&prefs::Nav { last_project: None });
        self.clear_jumps();
        self.nav.content_stack.set_visible_child_name("empty");
        self.nav.title.set_title("Rappel");
        self.nav.title.set_subtitle("");
        self.sync_view_widgets();
        self.refresh_list();
    }

    pub(super) fn show_project_sessions(&self, cwd: &str) {
        {
            let mut nav = self.nav.state.borrow_mut();
            nav.view = View::Sessions {
                project: cwd.to_string(),
            };
            nav.current = None;
            nav.reader_origin = None;
        }
        prefs::save_nav(&prefs::Nav {
            last_project: Some(cwd.to_string()),
        });
        self.dismiss_overlay_sidebar();
        self.clear_jumps();
        self.nav.title.set_title(&basename(cwd));
        self.nav.content_stack.set_visible_child_name("sessions");
        self.nav.main_scroll.vadjustment().set_value(0.0);
        self.refresh_main_list();
        self.update_sessions_subtitle();
        self.sync_view_widgets();
    }

    /// Opens the cross-project search results in the main pane.
    pub(super) fn show_all_results(&self) {
        {
            let mut nav = self.nav.state.borrow_mut();
            nav.view = View::AllResults;
            nav.current = None;
            nav.reader_origin = None;
        }
        self.dismiss_overlay_sidebar();
        self.clear_jumps();
        self.nav.title.set_title("All results");
        self.nav.content_stack.set_visible_child_name("sessions");
        self.nav.main_scroll.vadjustment().set_value(0.0);
        self.refresh_main_list();
        self.update_sessions_subtitle();
        self.sync_view_widgets();
    }

    /// Subtitle of the sessions view: full path + count, or the query.
    pub(super) fn update_sessions_subtitle(&self) {
        let nav = self.nav.state.borrow();
        let count = nav.main_shown.len();
        let plural = if count == 1 { "session" } else { "sessions" };
        let subtitle = match &nav.view {
            View::Sessions { project } => {
                format!("{} · {count} {plural}", sessions::tilde_path(project))
            }
            View::AllResults => format!("“{}” · {count} {plural}", self.sidebar.search.text()),
            _ => String::new(),
        };
        self.nav.title.set_subtitle(&subtitle);
    }

    pub(super) fn sync_view_widgets(&self) {
        let reader = self.nav.state.borrow().view == View::Reader;
        self.nav.close_reader.set_visible(reader);
        self.reader.filter_toggle.set_visible(reader);
        // Every view change starts with the filter bar dismissed.
        self.reader.filter_bar.set_search_mode(false);
        // Only meaningful while reading a session: hide it elsewhere.
        self.nav.session_menu.set_visible(reader);
        self.nav.session_menu.set_sensitive(reader);
    }

    pub(super) fn go_back(&self) {
        // Clone up front: the show_* calls below re-borrow mutably.
        let (view, origin) = {
            let nav = self.nav.state.borrow();
            (nav.view.clone(), nav.reader_origin.clone())
        };
        match view {
            View::Reader => match origin {
                Some(project) => self.show_project_sessions(&project),
                None => self.show_all_results(),
            },
            View::Sessions { .. } | View::AllResults => self.show_projects(),
            View::Projects => {}
        }
    }

    pub(super) fn show_session(self: &Rc<Ui>, index: usize) {
        {
            let mut nav = self.nav.state.borrow_mut();
            nav.reader_origin = origin_for(&nav.view, nav.reader_origin.as_deref());
            nav.view = View::Reader;
            nav.current = Some(index);
        }
        self.dismiss_overlay_sidebar();
        self.sync_view_widgets();
        self.render_reader();
    }

    /// On narrow windows the sidebar is an overlay: step aside once the
    /// user has picked something, so the content is visible.
    fn dismiss_overlay_sidebar(&self) {
        if self.split.is_collapsed() {
            self.split.set_show_sidebar(false);
        }
    }
}

fn origin_for(view: &View, previous: Option<&str>) -> Option<String> {
    match view {
        View::Sessions { project } => Some(project.clone()),
        View::AllResults => None,
        _ => previous.map(str::to_string),
    }
}

/// The last path component — a project's display name.
pub(super) fn basename(cwd: &str) -> String {
    cwd.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
        .to_string()
}

fn count_noun(searching: bool, count: usize) -> &'static str {
    match (searching, count == 1) {
        (true, true) => "match",
        (true, false) => "matches",
        (false, true) => "session",
        (false, false) => "sessions",
    }
}

/// /// Ellipsize path at start so the distinctive tail stays visible.
/// Stays a custom row: AdwActionRow subtitles ellipsize at the end and
/// cannot carry the full-path tooltip, both deliberate here.
pub(super) fn project_row(summary: &sessions::ProjectSummary, searching: bool) -> gtk::ListBoxRow {
    let title = gtk::Label::builder()
        .label(basename(&summary.cwd))
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let parent_end = summary.cwd.rfind('/').unwrap_or(summary.cwd.len());
    let parent = sessions::tilde_path(&summary.cwd[..parent_end]);
    let count_label = format!("{} {}", summary.count, count_noun(searching, summary.count));
    let caption = gtk::Label::builder()
        .label(format!("{parent} · {count_label}"))
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .css_classes(["dim-label", "caption", "numeric"])
        .build();
    caption.set_tooltip_text(Some(&sessions::tilde_path(&summary.cwd)));
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    text.append(&title);
    text.append(&caption);
    let bullet = project_bullet(&summary.cwd);
    let row_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    row_box.append(&bullet);
    row_box.append(&text);
    gtk::ListBoxRow::builder().child(&row_box).build()
}

/// The pastel square marking a project row, top-aligned with the title.
fn project_bullet(cwd: &str) -> gtk::DrawingArea {
    let (r, g, b) = bullet_color(cwd);
    let bullet = gtk::DrawingArea::builder()
        .width_request(12)
        .height_request(12)
        .valign(gtk::Align::Start)
        .margin_top(4)
        .build();
    bullet.set_draw_func(move |_, cr, w, h| {
        rounded_rect(cr, 0.0, 0.0, f64::from(w), f64::from(h), 4.0);
        cr.set_source_rgb(r, g, b);
        let _ = cr.fill();
    });
    bullet
}

/// Stable pastel color for a project path: an FNV-1a hash picks the
/// hue, plus varied saturation (0.45–0.70) and lightness (0.66–0.80)
/// from other hash bits — thousands of combinations, so large project
/// lists rarely repeat. Same project, same color, across runs and
/// reorders.
pub(super) fn bullet_color(cwd: &str) -> (f64, f64, f64) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cwd.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hue = (hash % 360) as f64;
    let sat = 0.45 + ((hash >> 9) % 26) as f64 / 100.0;
    let light = 0.66 + ((hash >> 17) % 15) as f64 / 100.0;
    hsl_to_rgb(hue, sat, light)
}

/// HSL (hue in degrees) to RGB, all channels in 0..=1. Branch-free
/// form of the CSS spec formula, so complexity stays minimal.
fn hsl_to_rgb(hue: f64, sat: f64, light: f64) -> (f64, f64, f64) {
    let a = sat * light.min(1.0 - light);
    let channel = |n: f64| {
        let k = (n + hue / 30.0) % 12.0;
        light - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (channel(0.0), channel(8.0), channel(4.0))
}

/// A filled-ready rounded rectangle path.
fn rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

/// The header row of a search: opens the cross-project results list.
fn all_results_row(count: usize) -> gtk::ListBoxRow {
    let label = gtk::Label::builder()
        .label(format!("All results ({count})"))
        .xalign(0.0)
        .css_classes(["heading"])
        .hexpand(true)
        .build();
    let row_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    row_box.append(&gtk::Image::from_icon_name("system-search-symbolic"));
    row_box.append(&label);
    gtk::ListBoxRow::builder().child(&row_box).build()
}

fn session_row(session: &sessions::Session, with_project: bool) -> gtk::ListBoxRow {
    // Which harness produced the session, as a brand-tinted pill suffix.
    let harness_chip = gtk::Label::builder()
        .label(session.harness.label())
        .css_classes(["harness-chip", session.harness.chip_class(), "caption"])
        .valign(gtk::Align::Center)
        .build();
    let row = adw::ActionRow::builder()
        .title_lines(2)
        .activatable(true)
        .build();
    // Tabular figures for the date caption (inherits to the labels).
    row.add_css_class("numeric");
    // Titles are user text: & and < must not be parsed as markup, so
    // disable markup before setting them (the builder would parse early).
    row.set_use_markup(false);
    row.set_title(session.display_title());
    row.set_subtitle(&session_caption(session, with_project));
    row.add_suffix(&harness_chip);
    row.upcast()
}

fn session_caption(session: &sessions::Session, with_project: bool) -> String {
    let date = session.timestamp.get(..10).unwrap_or(&session.timestamp);
    if with_project {
        format!("{date} · {}", basename(&session.cwd))
    } else {
        date.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_primaries_are_exact_and_pastels_stay_in_range() {
        // Assert: pure red and green at full saturation, half lightness.
        let (r, g, b) = hsl_to_rgb(0.0, 1.0, 0.5);
        assert!((r - 1.0).abs() < 1e-9 && g.abs() < 1e-9 && b.abs() < 1e-9);
        let (r, g, b) = hsl_to_rgb(120.0, 1.0, 0.5);
        assert!(r.abs() < 1e-9 && (g - 1.0).abs() < 1e-9 && b.abs() < 1e-9);
        // Assert: every pastel hue stays within valid channels.
        for hue in (0..360).step_by(37) {
            let (r, g, b) = hsl_to_rgb(f64::from(hue), 0.55, 0.72);
            for ch in [r, g, b] {
                assert!((0.0..=1.0).contains(&ch), "hue {hue} channel {ch}");
            }
        }
    }
}
