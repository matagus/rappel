//! The transcript reader: item widgets, folds, jumps and the filter bar.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use rappel::edit_diff;
use rappel::sessions;
use rappel::transcript::{self, Item};

use crate::prefs::{self, Filters};
use crate::ui::diff_view;
use crate::ui::markdown_view;
use crate::ui::tool_view;

use super::widgets::{clear_box, clear_list_box, item_rule, mono_label, turn_rule};
use super::{SHOW_FILTERS, Ui};

/// Items built per idle callback while a transcript fills in. Small
/// enough that one batch stays well under a frame on a slow machine,
/// large enough that a long session finishes in a few dozen callbacks.
const FILL_BATCH: usize = 8;

pub(super) fn build_reader() -> (gtk::Label, gtk::Box, gtk::ScrolledWindow) {
    let meta_row = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        // WordChar breaks overlong tokens (paths, URLs) so they cannot
        // inflate the minimum width of the whole window.
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        // / Focusable selectable labels auto-select all text on focus.
        .can_focus(false)
        .css_classes(["meta-row", "caption", "numeric"])
        .margin_top(12)
        .margin_start(24)
        .margin_end(24)
        .visible(false)
        .build();
    let reader = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(10)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    column.append(&meta_row);
    column.append(&reader);
    // A readable measure on wide windows; the clamp relaxes on narrow ones.
    let clamp = adw::Clamp::builder()
        .maximum_size(750)
        .child(&column)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    (meta_row, reader, scroll)
}

/// The on-demand filter bar (GtkSearchBar pattern): hidden until the
/// header toggle or Ctrl/Cmd+Shift+F reveals it. Show filters are plain
/// checkboxes; advanced filters stay in the Filters menu.
pub(super) fn build_filter_bar(
    mut filters: Filters,
) -> (
    gtk::SearchBar,
    [gtk::CheckButton; 4],
    gtk::Button,
    adw::SwitchRow,
    gtk::ListBox,
) {
    let show_checks = SHOW_FILTERS.map(|(label, field)| {
        let check = gtk::CheckButton::builder()
            .label(label)
            .active(*field(&mut filters))
            .build();
        check.set_widget_name(&format!("show-{}", label.to_lowercase()));
        check
    });

    let fold_all = gtk::Button::builder()
        .label("Expand all")
        .css_classes(["flat", "caption"])
        .tooltip_text("Open or close every tool run and thinking fold")
        .hexpand(true)
        .halign(gtk::Align::End)
        .build();

    // Advanced filters live in a menu-style popover: two-state options
    // are switch rows, per the boxed-lists and style-classes docs.
    let errors_only = adw::SwitchRow::builder()
        .active(filters.errors_only)
        .build();
    errors_only.set_use_markup(false);
    errors_only.set_title("Only runs with errors");
    let errors_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    errors_list.append(&errors_only);
    let tool_checks = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    pop_box.append(&errors_list);
    pop_box.append(
        &gtk::Label::builder()
            .label("Show tools:")
            .xalign(0.0)
            .margin_top(6)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["dim-label", "caption", "heading"])
            .build(),
    );
    pop_box.append(&tool_checks);
    let popover = gtk::Popover::builder()
        .css_classes(["menu"])
        .child(&pop_box)
        .build();
    let advanced = gtk::MenuButton::builder()
        .label("Filters")
        .tooltip_text("Advanced filters")
        .css_classes(["flat", "caption"])
        .popover(&popover)
        .build();

    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();
    for check in &show_checks {
        row.append(check);
    }
    row.append(&fold_all);
    row.append(&advanced);

    let bar = gtk::SearchBar::builder()
        .child(&row)
        .search_mode_enabled(false)
        .build();
    (bar, show_checks, fold_all, errors_only, tool_checks)
}

impl Ui {
    /// Fills the reader from the current session. The view switches and
    /// the header lands immediately; transcript widgets then arrive in
    /// small idle-time batches so opening a big session never blocks the
    /// main loop (issue #82).
    pub(super) fn render_reader(&self) {
        let (session, filters) = {
            let state = self.state.borrow();
            let Some(index) = state.current else { return };
            (state.all[index].clone(), state.filters.clone())
        };
        clear_box(&self.reader);
        self.meta_row
            .set_label(&transcript::metadata_label(session.metadata()));
        self.meta_row.set_visible(true);
        self.fold_all.set_label("Expand all");
        self.folds_expanded.set(false);
        self.title.set_title(session.display_title());
        self.title.set_subtitle(&format!(
            "{} · {}",
            session.cwd,
            session.timestamp.get(..10).unwrap_or(&session.timestamp)
        ));
        self.content_stack.set_visible_child_name("reader");
        self.reader_scroll.vadjustment().set_value(0.0);
        self.render_transcript(&session, &filters);
    }

    /// Refills the per-tool checkboxes when the session's tool set changes,
    /// wiring each one as it is created with its name captured.
    pub(super) fn rebuild_tool_checks(&self, ui: &Rc<Ui>, names: &[String], filters: &Filters) {
        if self.check_names.borrow().as_slice() == names {
            return;
        }
        clear_list_box(&self.tool_checks);
        for name in names {
            let row = adw::SwitchRow::builder()
                .active(!filters.hidden_tools.contains(name))
                .build();
            row.set_use_markup(false);
            row.set_title(name);
            let ui2 = ui.clone();
            let name = name.clone();
            row.connect_active_notify(move |r| {
                {
                    let mut state = ui2.state.borrow_mut();
                    if r.is_active() {
                        state.filters.hidden_tools.retain(|t| t != &name);
                    } else if !state.filters.hidden_tools.contains(&name) {
                        state.filters.hidden_tools.push(name.clone());
                    }
                    prefs::save(&state.filters);
                }
                ui2.render_reader();
            });
            self.tool_checks.append(&row);
        }
        *self.check_names.borrow_mut() = names.to_vec();
    }

    /// Clears the prompt jump list (called before re-rendering).
    pub(super) fn clear_jumps(&self) {
        clear_list_box(&self.jumps);
        self.jump_targets.borrow_mut().clear();
        if let Some(scroll) = self.jumps.parent() {
            scroll.set_visible(false);
        }
    }

    /// Adds one prompt to the jump list; activating scrolls it into view.
    pub(super) fn add_jump(&self, label: &str, target: &gtk::Widget) {
        let row = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .wrap(true)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption"])
            .margin_top(4)
            .margin_bottom(4)
            .margin_start(6)
            .margin_end(6)
            .build();
        self.jumps.append(&row);
        if let Some(scroll) = self.jumps.parent() {
            scroll.set_visible(true);
        }
        self.jump_targets.borrow_mut().push(target.clone());
    }

    /// Scrolls the reader so `target` sits near the top.
    pub(super) fn scroll_to(&self, target: &gtk::Widget) {
        let Some(point) = target.compute_point(&self.reader, &gtk::graphene::Point::zero()) else {
            return;
        };
        let adj = self.reader_scroll.vadjustment();
        let max = (adj.upper() - adj.page_size()).max(0.0);
        adj.set_value((f64::from(point.y()) - 8.0).clamp(0.0, max));
    }

    /// Opens or closes every run/thinking fold of the current render.
    pub(super) fn set_folds_expanded(&self, expand: bool) {
        for expander in self.folds.borrow().iter() {
            expander.set_expanded(expand);
        }
        self.folds_expanded.set(expand);
    }

    /// Starts filling the reader with the session's visible items. The
    /// first batch is built synchronously so the reader is never blank;
    /// the rest arrive via idle callbacks, keeping the main loop free
    /// between batches. A new render bumps `render_gen`, which retires
    /// any fill still in flight.
    pub(super) fn render_transcript(&self, session: &sessions::Session, filters: &Filters) {
        self.clear_jumps();
        self.folds.borrow_mut().clear();
        let items = transcript::items(session.events());
        // / Full tool set keeps checkboxes stable while chips filter items.
        self.sync_tool_checks(&items, filters);
        let ctx = markdown_view::Ctx::new(&session.cwd).with_scheme(self.code_scheme.get());
        let visible: Vec<Item> = items
            .iter()
            .filter_map(|i| transcript::visible(i, filters))
            .map(|cow| cow.into_owned())
            .collect();
        let generation = self.render_gen.get() + 1;
        self.render_gen.set(generation);
        if visible.is_empty() {
            self.append_empty_notice();
            return;
        }
        let shown_any = self.append_batch(&visible, 0, &ctx);
        if shown_any < visible.len() {
            self.schedule_fill(visible, shown_any, ctx, generation);
        }
    }

    /// Appends up to `FILL_BATCH` items starting at `start`, with rules
    /// only between visible items. Returns how many items are now shown.
    fn append_batch(&self, items: &[Item], start: usize, ctx: &markdown_view::Ctx) -> usize {
        let end = (start + FILL_BATCH).min(items.len());
        for (offset, item) in items[start..end].iter().enumerate() {
            // Rules only between visible items.
            if start + offset > 0 {
                self.reader.append(&item_separator(item));
            }
            self.append_item(item, ctx);
        }
        end
    }

    /// Queues the next batch at idle priority. Each callback re-checks
    /// the generation and that the reader view is still up, then builds
    /// one batch and re-queues itself until the transcript is complete.
    fn schedule_fill(
        &self,
        items: Vec<Item>,
        start: usize,
        ctx: markdown_view::Ctx,
        generation: u64,
    ) {
        let Some(ui) = self.weak_self.borrow().as_ref().and_then(|w| w.upgrade()) else {
            return;
        };
        let cells = Rc::new((RefCell::new(items), RefCell::new(ctx), Cell::new(start)));
        gtk4::glib::idle_add_local(move || {
            if ui.render_gen.get() != generation
                || ui.content_stack.visible_child_name().as_deref() != Some("reader")
            {
                return gtk4::glib::ControlFlow::Break;
            }
            let (items, ctx, next) = &*cells;
            let start = next.get();
            let shown = ui.append_batch(&items.borrow(), start, &ctx.borrow());
            if shown >= items.borrow().len() {
                return gtk4::glib::ControlFlow::Break;
            }
            next.set(shown);
            gtk4::glib::ControlFlow::Continue
        });
    }

    pub(super) fn sync_tool_checks(&self, items: &[Item], filters: &Filters) {
        if let Some(ui) = self.weak_self.borrow().as_ref().and_then(|w| w.upgrade()) {
            self.rebuild_tool_checks(&ui, &transcript::tool_names(items), filters);
        }
    }

    pub(super) fn append_empty_notice(&self) {
        let page = adw::StatusPage::builder()
            .icon_name("text-x-generic-symbolic")
            .title("This session has no conversation yet.")
            .build();
        page.add_css_class("compact");
        self.reader.append(&page);
    }

    /// Appends one visible item's widget; prompts also join the jump list.
    pub(super) fn append_item(&self, item: &Item, ctx: &markdown_view::Ctx) {
        let widget = match item {
            Item::Prompt { text, images } => {
                let w = prompt_widget(text, images, ctx);
                self.add_jump(&sessions::squeeze_line(text), &w);
                w
            }
            Item::Thinking { text } => thinking_widget(text, &mut self.folds.borrow_mut(), ctx),
            Item::Text { text, final_answer } => text_widget(text, *final_answer, ctx),
            Item::Run(run) => run_widget(run, &mut self.folds.borrow_mut(), ctx),
        };
        self.reader.append(&widget);
    }
}

/// The user's prompt: the full text as markdown, then any attached
/// images. The accent border marks it apart from the agent's replies.
/// The divider before an item: a user prompt opens a new turn and gets
/// the heavier rule; within a turn the rule stays a light hairline.
fn item_separator(item: &Item) -> gtk::Widget {
    if matches!(item, Item::Prompt { .. }) {
        turn_rule()
    } else {
        item_rule()
    }
}

pub(super) fn prompt_widget(
    text: &str,
    images: &[sessions::PromptImage],
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let block = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["prompt-block"])
        .margin_top(10)
        .build();
    block.append(&role_label("You"));
    markdown_view::render_into(&block, text, ctx);
    append_attached_images(&block, images);
    block.upcast()
}

/// Narration as a plain block; the final answer adds a speaker label
/// and the answer-card styling.
fn text_widget(text: &str, final_answer: bool, ctx: &markdown_view::Ctx) -> gtk::Widget {
    let spacing = if final_answer { 6 } else { 10 };
    let block = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    if final_answer {
        block.add_css_class("answer-block");
        block.append(&role_label("Assistant"));
    }
    markdown_view::render_into(&block, text, ctx);
    block.upcast()
}

/// A small speaker label ("You" / "Assistant") above a turn's content.
fn role_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["role-label", "caption", "dim-label"])
        .build()
}

/// Appends each attached image under the text; bad payloads keep
/// their placeholder inside `attached_image_widget`.
fn append_attached_images(block: &gtk::Box, images: &[sessions::PromptImage]) {
    for image in images {
        block.append(&markdown_view::attached_image_widget(image));
    }
}

/// Reasoning, folded away until asked for.
fn thinking_widget(
    text: &str,
    folds: &mut Vec<adw::ExpanderRow>,
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let expander = adw::ExpanderRow::builder().build();
    // add_css_class keeps the widget's internal "expander" class, which
    // the arrow rotation styles match on (builder css_classes replaces it).
    expander.add_css_class("thinking-fold");
    // Plain-text titles: set use-markup before the title, or the builder
    // parses & and < as markup and drops the text on error.
    expander.set_use_markup(false);
    expander.set_title(&transcript::thinking_label(text));
    let body = mono_label(text, ctx);
    body.remove_css_class("monospace");
    // Full-strength text: reasoning must stay readable (no dim-label).
    expander.add_row(&body_row(body.upcast()));
    folds.push(expander.clone());
    fold_list(&expander).upcast()
}

fn run_widget(
    run: &transcript::Run,
    folds: &mut Vec<adw::ExpanderRow>,
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let expander = adw::ExpanderRow::builder().build();
    expander.add_css_class("run-fold");
    expander.set_use_markup(false);
    expander.set_title(&run.summary());
    // Calls nest inside the run; the expander's inner list draws its
    // own separators between them.
    for call in &run.calls {
        expander.add_row(&call_widget(call, ctx));
    }
    folds.push(expander.clone());
    outer.append(&fold_list(&expander));
    // Errors are never hidden by a fold.
    for call in run.calls.iter().filter(|c| c.is_error) {
        outer.append(&error_row(call, ctx));
    }
    outer.upcast()
}

fn call_widget(call: &transcript::Call, ctx: &markdown_view::Ctx) -> adw::ExpanderRow {
    let expander = adw::ExpanderRow::builder().build();
    expander.add_css_class("call-fold");
    expander.set_use_markup(true);
    let diffs = edit_diff::file_diffs(&call.call.name, &call.call.args_json);
    if diffs.is_empty() {
        plain_call_body(&expander, call, ctx);
    } else {
        diff_call_body(&expander, call, &diffs, ctx);
    }
    expander
}

/// Non-edit calls: a styled title plus a tool-specific result (or the
/// generic output). Argument JSON is intentionally not rendered.
fn plain_call_body(expander: &adw::ExpanderRow, call: &transcript::Call, ctx: &markdown_view::Ctx) {
    expander.set_title(&call_title_markup(call));
    if !call.output.is_empty() {
        let widget = if call.is_error {
            output_widget(&call.output, true, ctx)
        } else {
            tool_view::result_widget(call, ctx)
                .unwrap_or_else(|| output_widget(&call.output, false, ctx))
        };
        expander.add_row(&body_row(widget));
    }
}

/// Edits render as a summary-first diff instead of raw arguments; a
/// failed edit still surfaces its error output below the diff.
fn diff_call_body(
    expander: &adw::ExpanderRow,
    call: &transcript::Call,
    diffs: &[edit_diff::FileDiff],
    ctx: &markdown_view::Ctx,
) {
    expander.set_title(&diff_view::call_title(
        &call.call.name,
        diffs,
        call.duration_ms,
        ctx,
    ));
    expander.add_row(&body_row(diff_view::render(diffs, ctx)));
    if call.is_error && !call.output.is_empty() {
        expander.add_row(&body_row(output_widget(&call.output, true, ctx)));
    }
}

/// A non-edit call's title as markup: shell commands set in monospace,
/// elapsed time in secondary gray.
fn call_title_markup(call: &transcript::Call) -> String {
    let mut label = format!("⚙ {}", markdown_view::escape(&call.call.name));
    if !call.call.key_arg.is_empty() {
        let arg = markdown_view::escape(&call.call.key_arg);
        if tool_view::is_command_tool(&call.call.name) {
            let _ = write!(label, " · <tt>{arg}</tt>");
        } else {
            let _ = write!(label, " · {arg}");
        }
    }
    if let Some(ms) = call.duration_ms {
        let _ = write!(label, " · {}", diff_view::duration_span(ms));
    }
    label
}

/// One fold as a separate card, the standard boxed-list presentation.
fn fold_list(row: &adw::ExpanderRow) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list-separate"])
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.append(row);
    list
}

/// Expanded fold content: a non-interactive row with breathing room.
fn body_row(child: gtk::Widget) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .child(&child)
        .activatable(false)
        .selectable(false)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build()
}

/// Tool output: long text starts as a preview with a "show all" button.
fn output_widget(output: &str, is_error: bool, ctx: &markdown_view::Ctx) -> gtk::Widget {
    let (preview, hidden) = transcript::output_preview(output);
    let label = mono_label(&preview, ctx);
    // Body-size monospace: output is substance, not a caption.
    label.remove_css_class("caption");
    label.add_css_class("tool-output");
    label.add_css_class("card");
    if is_error {
        label.add_css_class("error");
    }
    if hidden == 0 {
        return label.upcast();
    }
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let more = gtk::Button::builder()
        .label(format!("Show all · {hidden} more lines"))
        .css_classes(["flat", "caption"])
        .halign(gtk::Align::Start)
        .build();
    {
        let label2 = label.clone();
        let more2 = more.clone();
        let full = output.to_string();
        let ctx = ctx.clone();
        more.connect_clicked(move |_| {
            label2.set_label(&markdown_view::autolink(&full, &ctx));
            more2.set_visible(false);
        });
    }
    outer.append(&label);
    outer.append(&more);
    outer.upcast()
}

/// A failed call, shown under its folded run so errors always surface.
fn error_row(call: &transcript::Call, ctx: &markdown_view::Ctx) -> gtk::Widget {
    let mut label = format!("✗ {} failed", call.call.name);
    if !call.call.key_arg.is_empty() {
        let _ = write!(label, " · {}", call.call.key_arg);
    }
    let expander = adw::ExpanderRow::builder().css_classes(["error"]).build();
    expander.set_use_markup(false);
    expander.set_title(&label);
    let output = if call.output.is_empty() {
        mono_label("(no output)", ctx).upcast()
    } else {
        output_widget(&call.output, true, ctx)
    };
    expander.add_row(&body_row(output));
    fold_list(&expander).upcast()
}
