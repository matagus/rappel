//! Signal and action wiring for the window's widgets.

//! Handlers capture the UI with `glib::clone!`: `#[weak]` keeps a
//! closure from owning the `Rc<Ui>` it was wired from (so the window is
//! never kept alive by its own signals) and upgrades-or-returns, while
//! `#[strong]` marks the GTK objects a handler outlives by design.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::glib::clone;
use libadwaita as adw;
use libadwaita::prelude::*;

use rappel::sessions;

use crate::prefs;

use super::{RowKind, SHOW_FILTERS, Ui, View};

impl Ui {
    pub(super) fn confirm_delete(self: &Rc<Ui>) {
        let (path, title) = {
            let Some(index) = self.nav.state.borrow().current else {
                return;
            };
            let s = &self.all.borrow()[index];
            (s.path.clone(), s.display_title().to_string())
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Delete this session?")
            .body(format!(
                "“{title}” will be permanently removed from disk. This cannot be undone."
            ))
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let window = self
            .split
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        // The dialog outlives this frame; the UI is optional (the window
        // may be gone by the time the user answers).
        dialog.choose(
            window.as_ref(),
            None::<&gio::Cancellable>,
            clone!(
                #[weak(rename_to = ui)]
                self,
                #[strong]
                window,
                #[strong]
                path,
                move |response| {
                    if response != "delete" {
                        return;
                    }
                    let session = ui.all.borrow().iter().find(|s| s.path == path).cloned();
                    let Some(session) = session else { return };
                    if let Err(err) = sessions::delete(&session) {
                        let fail = adw::AlertDialog::builder()
                            .heading("Could not delete the session")
                            .body(err.to_string())
                            .build();
                        fail.add_response("ok", "OK");
                        fail.choose(window.as_ref(), None::<&gio::Cancellable>, |_| {});
                        return;
                    }
                    // Drop each borrow before taking the next: every index
                    // into the store shifts down by one.
                    let pos = ui
                        .all
                        .borrow()
                        .iter()
                        .position(|s| s.path == path)
                        .expect("the session is listed");
                    ui.all.borrow_mut().remove(pos);
                    {
                        let mut nav = ui.nav.state.borrow_mut();
                        nav.current = None;
                        shift_indices(&mut nav.main_shown, pos);
                    }
                    {
                        let mut sidebar = ui.sidebar.state.borrow_mut();
                        shift_indices(&mut sidebar.shown, pos);
                    }
                    ui.after_delete(Some(session.cwd.clone()));
                    let toast = adw::Toast::builder()
                        .title("Session deleted")
                        .use_markup(false)
                        .build();
                    ui.toast_overlay.add_toast(toast);
                },
            ),
        );
    }

    pub(super) fn after_delete(&self, deleted_cwd: Option<String>) {
        let (view, origin) = {
            let nav = self.nav.state.borrow();
            (nav.view.clone(), nav.reader_origin.clone())
        };
        let project_gone = |p: &str| {
            deleted_cwd.as_deref() == Some(p) && !self.all.borrow().iter().any(|s| s.cwd == p)
        };
        match view {
            View::Sessions { project } if project_gone(&project) => self.show_projects(),
            View::Reader => match origin {
                Some(project) if project_gone(&project) => self.show_projects(),
                Some(project) => self.show_project_sessions(&project),
                None => self.show_all_results(),
            },
            _ => self.refresh_list(),
        }
    }
}

/// Drops the deleted index from a shown-list and shifts the rest down.
fn shift_indices(list: &mut Vec<usize>, pos: usize) {
    list.retain(|&i| i != pos);
    for i in list.iter_mut() {
        if *i > pos {
            *i -= 1;
        }
    }
}

pub(super) fn connect_signals(ui: &Rc<Ui>, window: &adw::ApplicationWindow) {
    let actions = gio::SimpleActionGroup::new();
    let delete = gio::SimpleAction::new("delete", None);
    delete.connect_activate(clone!(
        #[weak]
        ui,
        move |_, _| ui.confirm_delete()
    ));
    actions.add_action(&delete);
    ui.split.insert_action_group("session", Some(&actions));

    // Navigation actions live on the window so their accelerators work
    // regardless of which widget holds focus (widget-level groups are
    // only reachable from inside that widget).
    let back = gio::SimpleAction::new("back", None);
    back.connect_activate(clone!(
        #[weak]
        ui,
        move |_, _| ui.go_back()
    ));
    window.add_action(&back);
    connect_sidebar(ui, window);
    connect_signals_rest(ui);
}

/// Sidebar collapse/expand: header toggle, reveal button and F9, all
/// driving the split view's `show-sidebar`.
fn connect_sidebar(ui: &Rc<Ui>, window: &adw::ApplicationWindow) {
    let toggle = gio::SimpleAction::new_stateful("toggle-sidebar", None, &true.to_variant());
    ui.sidebar_toggle.connect_toggled(clone!(
        #[weak]
        ui,
        move |b| {
            ui.split.set_show_sidebar(b.is_active());
        }
    ));
    // Keep the toggle, reveal button and action state in step with the
    // split view — including collapses driven by the window breakpoint.
    ui.split.connect_show_sidebar_notify(clone!(
        #[weak]
        ui,
        #[strong]
        toggle,
        move |split| {
            let shown = split.shows_sidebar();
            if ui.sidebar_toggle.is_active() != shown {
                ui.sidebar_toggle.set_active(shown);
            }
            ui.sidebar_show.set_visible(!shown);
            let state = toggle.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
            if state != shown {
                toggle.set_state(&shown.to_variant());
            }
        }
    ));
    toggle.connect_activate(clone!(
        #[weak]
        ui,
        move |action, _| {
            let active = action.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
            action.set_state(&(!active).to_variant());
            ui.split.set_show_sidebar(!active);
        }
    ));
    window.add_action(&toggle);
    ui.sidebar_show.connect_clicked(clone!(
        #[weak]
        ui,
        move |_| ui.split.set_show_sidebar(true)
    ));
    if let Some(app) = window.application() {
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
    }
    // Esc is handled by controllers, not an accelerator: window accels
    // run in the capture phase at the toplevel and would swallow Esc
    // before the search field can clear itself. The window-level
    // fallback only fires when no widget (entry, dialog, popover)
    // consumed the key first.
    let esc = gtk::EventControllerKey::new();
    esc.connect_key_pressed(clone!(
        #[weak]
        ui,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                ui.go_back();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(esc);
}

/// Esc in the search field: clear the query first; when already
/// empty, fall back to closing the session / going back. Capture
/// phase runs before the entry's own Esc handler (stop-search).
fn connect_search_escape(ui: &Rc<Ui>) {
    let search = ui.sidebar.search.clone();
    let esc = gtk::EventControllerKey::new();
    esc.set_propagation_phase(gtk::PropagationPhase::Capture);
    esc.connect_key_pressed(clone!(
        #[weak]
        ui,
        #[strong]
        search,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                if search.text().is_empty() {
                    ui.go_back();
                } else {
                    search.set_text("");
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    ui.sidebar.search.add_controller(esc);
}

fn connect_signals_rest(ui: &Rc<Ui>) {
    connect_search_changed(ui);
    connect_search_escape(ui);
    connect_close_reader(ui);
    connect_main_list(ui);
    connect_errors_only(ui);
    connect_jumps(ui);
    connect_fold_all(ui);
    connect_show_checks(ui);
    connect_filter_bar(ui);
    connect_sidebar_selection(ui);
}

fn connect_search_changed(ui: &Rc<Ui>) {
    ui.sidebar.search.connect_search_changed(clone!(
        #[weak]
        ui,
        move |_| ui.refresh_list()
    ));
}

fn connect_close_reader(ui: &Rc<Ui>) {
    ui.nav.close_reader.connect_clicked(clone!(
        #[weak]
        ui,
        move |_| ui.go_back()
    ));
}

fn connect_main_list(ui: &Rc<Ui>) {
    ui.nav.main_list.connect_row_activated(clone!(
        #[weak]
        ui,
        move |_, row| {
            // Bind first: the borrow must drop before show_session re-borrows.
            let index = ui
                .nav
                .state
                .borrow()
                .main_shown
                .get(row.index() as usize)
                .copied();
            index.inspect(|&index| ui.show_session(index));
        }
    ));
}

fn connect_errors_only(ui: &Rc<Ui>) {
    ui.reader.errors_only.connect_active_notify(clone!(
        #[weak]
        ui,
        move |row| {
            {
                let mut reader = ui.reader.state.borrow_mut();
                reader.filters.errors_only = row.is_active();
                prefs::save(&reader.filters);
            }
            ui.render_reader();
        }
    ));
}

fn connect_jumps(ui: &Rc<Ui>) {
    ui.reader.jumps.connect_row_activated(clone!(
        #[weak]
        ui,
        move |_, row| {
            let target = ui
                .reader
                .jump_targets
                .borrow()
                .get(row.index() as usize)
                .cloned();
            target.inspect(|target| ui.scroll_to(target));
        }
    ));
}

fn connect_fold_all(ui: &Rc<Ui>) {
    ui.reader.fold_all.connect_clicked(clone!(
        #[weak]
        ui,
        move |button| {
            // The label names the action: expanding when runs are folded.
            let expand = !ui.reader.folds_expanded.get();
            ui.set_folds_expanded(expand);
            button.set_label(["Expand all", "Collapse all"][usize::from(expand)]);
        }
    ));
}

/// Header toggle and search bar stay in step both ways, so Esc (which
/// the search bar handles itself) also unpresses the toggle.
fn connect_filter_bar(ui: &Rc<Ui>) {
    ui.reader.filter_toggle.connect_toggled(clone!(
        #[strong(rename_to = bar)]
        ui.reader.filter_bar,
        move |b| {
            bar.set_search_mode(b.is_active());
        }
    ));
    ui.reader
        .filter_bar
        .connect_search_mode_enabled_notify(clone!(
            #[strong(rename_to = toggle)]
            ui.reader.filter_toggle,
            move |bar| {
                if toggle.is_active() != bar.is_search_mode() {
                    toggle.set_active(bar.is_search_mode());
                }
            }
        ));
}

fn connect_show_checks(ui: &Rc<Ui>) {
    ui.reader
        .show_checks
        .iter()
        .zip(SHOW_FILTERS)
        .for_each(|(button, (_, field))| {
            button.connect_toggled(clone!(
                #[weak]
                ui,
                move |b| {
                    let active = b.is_active();
                    {
                        let mut reader = ui.reader.state.borrow_mut();
                        *field(&mut reader.filters) = active;
                        prefs::save(&reader.filters);
                    }
                    ui.render_reader();
                }
            ));
        });
}

fn connect_sidebar_selection(ui: &Rc<Ui>) {
    ui.sidebar.list.connect_row_selected(clone!(
        #[weak]
        ui,
        move |_, row| {
            let kind = row
                .filter(|_| !ui.sidebar.state.borrow().syncing_selection)
                .and_then(|r| {
                    ui.sidebar
                        .state
                        .borrow()
                        .sidebar_kinds
                        .get(r.index() as usize)
                        .cloned()
                });
            match kind {
                Some(RowKind::Project(cwd)) => ui.show_project_sessions(&cwd),
                Some(RowKind::AllResults) => ui.show_all_results(),
                _ => {}
            }
        }
    ));
}
