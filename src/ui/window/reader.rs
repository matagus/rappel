//! The transcript reader: item widgets, folds, jumps and filter chips.

use std::fmt::Write as _;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;

use rappel::sessions;
use rappel::transcript::{self, Item};

use crate::prefs::{self, Filters};
use crate::ui::markdown_view;

use super::widgets::{chip, clear_box, clear_list_box, item_rule, mono_label};
use super::{CHIPS, Ui};

pub(super) fn build_reader() -> (gtk::Label, gtk::Box, gtk::ScrolledWindow) {
    let meta_row = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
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
    let scroll = gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    (meta_row, reader, scroll)
}

pub(super) fn build_chips(
    mut filters: Filters,
) -> (
    gtk::Box,
    [gtk::ToggleButton; 4],
    gtk::Button,
    gtk::CheckButton,
    gtk::Box,
) {
    let chip_buttons = CHIPS.map(|(label, field)| chip(label, *field(&mut filters)));
    let chips = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        // .toolbar gives the row the standard bar background, flat
        // buttons and 6px margins/spacing (see the style classes docs).
        .css_classes(["toolbar"])
        .build();
    chips.append(
        &gtk::Label::builder()
            .label("Show:")
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    for button in &chip_buttons {
        chips.append(button);
    }
    let fold_all = gtk::Button::builder()
        .label("Expand all")
        .css_classes(["flat", "caption"])
        .tooltip_text("Open or close every tool run and thinking fold")
        .hexpand(true)
        .halign(gtk::Align::End)
        .build();
    chips.append(&fold_all);

    // Advanced filters live in a popover so the chip row stays simple.
    let errors_only = gtk::CheckButton::builder()
        .label("Only runs with errors")
        .active(filters.errors_only)
        .build();
    let tool_checks = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(10)
        .margin_end(10)
        .build();
    pop_box.append(&errors_only);
    pop_box.append(
        &gtk::Label::builder()
            .label("Show tools:")
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    pop_box.append(&tool_checks);
    let popover = gtk::Popover::builder().child(&pop_box).build();
    let advanced = gtk::MenuButton::builder()
        .label("Filters")
        .tooltip_text("Advanced filters")
        .css_classes(["flat", "caption"])
        .popover(&popover)
        .build();
    chips.append(&advanced);
    (chips, chip_buttons, fold_all, errors_only, tool_checks)
}

impl Ui {
    /// Fills the reader from the current session.
    pub(super) fn render_reader(&self) {
        let state = self.state.borrow();
        let Some(index) = state.current else { return };
        let session = &state.all[index];
        clear_box(&self.reader);
        self.meta_row
            .set_label(&transcript::metadata_label(session.metadata()));
        self.meta_row.set_visible(true);
        self.render_transcript(session, &state.filters);
        self.fold_all.set_label("Expand all");
        self.folds_expanded.set(false);
        self.title.set_title(&session.title);
        self.title.set_subtitle(&format!(
            "{} · {}",
            session.cwd,
            session.timestamp.get(..10).unwrap_or(&session.timestamp)
        ));
        self.content_stack.set_visible_child_name("reader");
        self.reader_scroll.vadjustment().set_value(0.0);
    }

    /// Refills the per-tool checkboxes when the session's tool set changes,
    /// wiring each one as it is created with its name captured.
    pub(super) fn rebuild_tool_checks(&self, ui: &Rc<Ui>, names: &[String], filters: &Filters) {
        if self.check_names.borrow().as_slice() == names {
            return;
        }
        clear_box(&self.tool_checks);
        for name in names {
            let check = gtk::CheckButton::builder()
                .label(name)
                .active(!filters.hidden_tools.contains(name))
                .build();
            let ui2 = ui.clone();
            let name = name.clone();
            check.connect_toggled(move |b| {
                {
                    let mut state = ui2.state.borrow_mut();
                    if b.is_active() {
                        state.filters.hidden_tools.retain(|t| t != &name);
                    } else if !state.filters.hidden_tools.contains(&name) {
                        state.filters.hidden_tools.push(name.clone());
                    }
                    prefs::save(&state.filters);
                }
                ui2.render_reader();
            });
            self.tool_checks.append(&check);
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

    pub(super) fn render_transcript(&self, session: &sessions::Session, filters: &Filters) {
        self.clear_jumps();
        self.folds.borrow_mut().clear();
        let items = transcript::items(session.events());
        // / Full tool set keeps checkboxes stable while chips filter items.
        self.sync_tool_checks(&items, filters);
        let ctx = markdown_view::Ctx::new(&session.cwd).with_scheme(self.code_scheme.get());
        let mut shown_any = false;
        for item in items.iter().filter_map(|i| transcript::visible(i, filters)) {
            // / Rules only between visible items; filtered-out items leave no stray rules.
            if shown_any {
                self.reader.append(&item_rule());
            }
            self.append_item(&item, &ctx);
            shown_any = true;
        }
        if !shown_any {
            self.append_empty_notice();
        }
    }

    pub(super) fn sync_tool_checks(&self, items: &[Item], filters: &Filters) {
        if let Some(ui) = self.weak_self.borrow().as_ref().and_then(|w| w.upgrade()) {
            self.rebuild_tool_checks(&ui, &transcript::tool_names(items), filters);
        }
    }

    pub(super) fn append_empty_notice(&self) {
        self.reader.append(
            &gtk::Label::builder()
                .label("This session has no conversation yet.")
                .css_classes(["dim-label"])
                .build(),
        );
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
            Item::Text { text, .. } => {
                let block = gtk::Box::new(gtk::Orientation::Vertical, 10);
                markdown_view::render_into(&block, text, ctx);
                block.upcast()
            }
            Item::Run(run) => run_widget(run, &mut self.folds.borrow_mut(), ctx),
        };
        self.reader.append(&widget);
    }
}

/// The user's prompt as a heading, with an image count when attached,
/// followed by the attached images themselves.
pub(super) fn prompt_widget(
    text: &str,
    images: &[sessions::PromptImage],
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let block = prompt_heading(text, images.len(), ctx);
    append_attached_images(&block, images);
    block.upcast()
}

/// The prompt heading box: autolinked label with the image count.
fn prompt_heading(text: &str, image_count: usize, ctx: &markdown_view::Ctx) -> gtk::Box {
    let block = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["prompt-heading"])
        .margin_top(10)
        .build();
    let heading = gtk::Label::builder()
        .label(markdown_view::autolink(
            &transcript::prompt_label(text, image_count),
            ctx,
        ))
        .use_markup(true)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["heading"])
        .build();
    markdown_view::connect_links(&heading);
    block.append(&heading);
    block
}

/// Appends each attached image under the heading; bad payloads keep
/// their placeholder inside `attached_image_widget`.
fn append_attached_images(block: &gtk::Box, images: &[sessions::PromptImage]) {
    for image in images {
        block.append(&markdown_view::attached_image_widget(image));
    }
}

/// Reasoning, folded away until asked for.
fn thinking_widget(
    text: &str,
    folds: &mut Vec<gtk::Expander>,
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let expander = gtk::Expander::builder()
        .label("💭 Thinking")
        .css_classes(["dim-label", "thinking-fold"])
        .build();
    let body = mono_label(text, ctx);
    body.remove_css_class("monospace");
    body.add_css_class("dim-label");
    expander.set_child(Some(&body));
    folds.push(expander.clone());
    expander.upcast()
}

fn run_widget(
    run: &transcript::Run,
    folds: &mut Vec<gtk::Expander>,
    ctx: &markdown_view::Ctx,
) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let expander = gtk::Expander::builder()
        .label(run.summary())
        .css_classes(["run-fold"])
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .build();
    for (i, call) in run.calls.iter().enumerate() {
        if i > 0 {
            body.append(
                &gtk::Separator::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .css_classes(["call-rule"])
                    .build(),
            );
        }
        body.append(&call_widget(call, ctx));
    }
    expander.set_child(Some(&body));
    folds.push(expander.clone());
    outer.append(&expander);
    // Errors are never hidden by a fold.
    for call in run.calls.iter().filter(|c| c.is_error) {
        outer.append(&error_row(call, ctx));
    }
    outer.upcast()
}

fn call_widget(call: &transcript::Call, ctx: &markdown_view::Ctx) -> gtk::Widget {
    let expander = gtk::Expander::builder()
        .label(transcript::call_label(call))
        .css_classes(["call-fold"])
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .build();
    if !call.call.args_json.is_empty() && call.call.args_json != "{}" {
        body.append(&mono_label(&call.call.args_json, ctx));
    }
    if !call.output.is_empty() {
        body.append(&output_widget(&call.output, call.is_error, ctx));
    }
    expander.set_child(Some(&body));
    expander.upcast()
}

/// Tool output: long text starts as a preview with a "show all" button.
fn output_widget(output: &str, is_error: bool, ctx: &markdown_view::Ctx) -> gtk::Widget {
    let (preview, hidden) = transcript::output_preview(output);
    let label = mono_label(&preview, ctx);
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
    let expander = gtk::Expander::builder()
        .label(label)
        .css_classes(["error"])
        .build();
    let output = if call.output.is_empty() {
        mono_label("(no output)", ctx).upcast()
    } else {
        output_widget(&call.output, true, ctx)
    };
    expander.set_child(Some(&output));
    expander.upcast()
}
