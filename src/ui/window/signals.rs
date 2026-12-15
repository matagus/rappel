//! Signal and action wiring for the window's widgets.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use libadwaita as adw;
use libadwaita::prelude::*;

use rappel::sessions;

use crate::prefs;

use super::{RowKind, SHOW_FILTERS, Ui, View};

impl Ui {
    pub(super) fn confirm_delete(&self) {
        let (path, title) = {
            let state = self.state.borrow();
            let Some(index) = state.current else { return };
            let s = &state.all[index];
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
        let ui = self.weak_self.borrow().clone();
        let window = self
            .split
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        dialog.choose(
            window.clone().as_ref(),
            None::<&gio::Cancellable>,
            move |response| {
                if response != "delete" {
                    return;
                }
                let Some(ui) = ui.and_then(|w| w.upgrade()) else {
                    return;
                };
                let session = {
                    let state = ui.state.borrow();
                    state.all.iter().find(|s| s.path == path).cloned()
                };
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
                {
                    let mut state = ui.state.borrow_mut();
                    let pos = state.all.iter().position(|s| s.path == path).unwrap();
                    state.all.remove(pos);
                    state.current = None;
                    shift_indices(&mut state.shown, pos);
                    shift_indices(&mut state.main_shown, pos);
                }
                ui.after_delete(Some(session.cwd.clone()));
                let toast = adw::Toast::builder()
                    .title("Session deleted")
                    .use_markup(false)
                    .build();
                ui.toast_overlay.add_toast(toast);
            },
        );
    }

    pub(super) fn after_delete(&self, deleted_cwd: Option<String>) {
        let (view, origin) = {
            let state = self.state.borrow();
            (state.view.clone(), state.reader_origin.clone())
        };
        let project_gone = |p: &str| {
            deleted_cwd.as_deref() == Some(p) && !self.state.borrow().all.iter().any(|s| s.cwd == p)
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
    {
        let ui2 = ui.clone();
        delete.connect_activate(move |_, _| ui2.confirm_delete());
    }
    actions.add_action(&delete);
    ui.split.insert_action_group("session", Some(&actions));

    // Navigation actions live on the window so their accelerators work
    // regardless of which widget holds focus (widget-level groups are
    // only reachable from inside that widget).
    let back = gio::SimpleAction::new("back", None);
    {
        let ui2 = ui.clone();
        back.connect_activate(move |_, _| ui2.go_back());
    }
    window.add_action(&back);
    connect_sidebar(ui, window);
    connect_signals_rest(ui);
}

/// Sidebar collapse/expand: header toggle, reveal button and F9, all
/// driving the split view's `show-sidebar`.
fn connect_sidebar(ui: &Rc<Ui>, window: &adw::ApplicationWindow) {
    let toggle = gio::SimpleAction::new_stateful("toggle-sidebar", None, &true.to_variant());
    {
        let ui2 = ui.clone();
        ui.sidebar_toggle.connect_toggled(move |b| {
            ui2.split.set_show_sidebar(b.is_active());
        });
    }
    // Keep the toggle, reveal button and action state in step with the
    // split view — including collapses driven by the window breakpoint.
    {
        let ui2 = ui.clone();
        let toggle2 = toggle.clone();
        ui.split.connect_show_sidebar_notify(move |split| {
            let shown = split.shows_sidebar();
            if ui2.sidebar_toggle.is_active() != shown {
                ui2.sidebar_toggle.set_active(shown);
            }
            ui2.sidebar_show.set_visible(!shown);
            let state = toggle2
                .state()
                .and_then(|s| s.get::<bool>())
                .unwrap_or(true);
            if state != shown {
                toggle2.set_state(&shown.to_variant());
            }
        });
    }
    {
        let ui2 = ui.clone();
        toggle.connect_activate(move |action, _| {
            let active = action.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
            action.set_state(&(!active).to_variant());
            ui2.split.set_show_sidebar(!active);
        });
    }
    window.add_action(&toggle);
    {
        let ui2 = ui.clone();
        ui.sidebar_show
            .connect_clicked(move |_| ui2.split.set_show_sidebar(true));
    }
    if let Some(app) = window.application() {
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
    }
    // Esc is handled by controllers, not an accelerator: window accels
    // run in the capture phase at the toplevel and would swallow Esc
    // before the search field can clear itself. The window-level
    // fallback only fires when no widget (entry, dialog, popover)
    // consumed the key first.
    {
        let ui2 = ui.clone();
        let esc = gtk::EventControllerKey::new();
        esc.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                ui2.go_back();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(esc);
    }
}

/// Esc in the search field: clear the query first; when already
/// empty, fall back to closing the session / going back. Capture
/// phase runs before the entry's own Esc handler (stop-search).
fn connect_search_escape(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    let search = ui.search.clone();
    let esc = gtk::EventControllerKey::new();
    esc.set_propagation_phase(gtk::PropagationPhase::Capture);
    esc.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gtk::gdk::Key::Escape {
            if search.text().is_empty() {
                ui2.go_back();
            } else {
                search.set_text("");
            }
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    ui.search.add_controller(esc);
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
    let ui2 = ui.clone();
    ui.search
        .connect_search_changed(move |_| ui2.refresh_list());
}

fn connect_close_reader(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.close_reader.connect_clicked(move |_| ui2.go_back());
}

fn connect_main_list(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.main_list.connect_row_activated(move |_, row| {
        // Bind first: the borrow must drop before show_session re-borrows.
        let index = ui2
            .state
            .borrow()
            .main_shown
            .get(row.index() as usize)
            .copied();
        index.inspect(|&index| ui2.show_session(index));
    });
}

fn connect_errors_only(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.errors_only.connect_active_notify(move |row| {
        {
            let mut state = ui2.state.borrow_mut();
            state.filters.errors_only = row.is_active();
            prefs::save(&state.filters);
        }
        ui2.render_reader();
    });
}

fn connect_jumps(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.jumps.connect_row_activated(move |_, row| {
        let target = ui2.jump_targets.borrow().get(row.index() as usize).cloned();
        target.inspect(|target| ui2.scroll_to(target));
    });
}

fn connect_fold_all(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.fold_all.connect_clicked(move |button| {
        // The label names the action: expanding when runs are folded.
        let expand = !ui2.folds_expanded.get();
        ui2.set_folds_expanded(expand);
        button.set_label(["Expand all", "Collapse all"][usize::from(expand)]);
    });
}

/// Header toggle and search bar stay in step both ways, so Esc (which
/// the search bar handles itself) also unpresses the toggle.
fn connect_filter_bar(ui: &Rc<Ui>) {
    let bar = ui.filter_bar.clone();
    ui.filter_toggle
        .connect_toggled(move |b| bar.set_search_mode(b.is_active()));
    let toggle = ui.filter_toggle.clone();
    ui.filter_bar
        .connect_search_mode_enabled_notify(move |bar| {
            if toggle.is_active() != bar.is_search_mode() {
                toggle.set_active(bar.is_search_mode());
            }
        });
}

fn connect_show_checks(ui: &Rc<Ui>) {
    ui.show_checks
        .iter()
        .zip(SHOW_FILTERS)
        .for_each(|(button, (_, field))| {
            let ui2 = ui.clone();
            button.connect_toggled(move |b| {
                let active = b.is_active();
                {
                    let mut state = ui2.state.borrow_mut();
                    *field(&mut state.filters) = active;
                    prefs::save(&state.filters);
                }
                ui2.render_reader();
            });
        });
}

fn connect_sidebar_selection(ui: &Rc<Ui>) {
    let ui2 = ui.clone();
    ui.list.connect_row_selected(move |_, row| {
        let kind = row
            .filter(|_| !ui2.state.borrow().syncing_selection)
            .and_then(|r| {
                ui2.state
                    .borrow()
                    .sidebar_kinds
                    .get(r.index() as usize)
                    .cloned()
            });
        match kind {
            Some(RowKind::Project(cwd)) => ui2.show_project_sessions(&cwd),
            Some(RowKind::AllResults) => ui2.show_all_results(),
            _ => {}
        }
    });
}
