//! Small widget helpers shared by the sidebar and the reader.

use gtk4 as gtk;
use gtk4::prelude::*;

use crate::ui::markdown_view;

/// Removes every row from a list box.
pub(super) fn clear_list_box(list: &gtk::ListBox) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
}

/// Removes every child from a box.
pub(super) fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// The hairline drawn between two transcript items.
pub(super) fn item_rule() -> gtk::Widget {
    gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["item-rule"])
        .build()
        .upcast()
}

/// The heavier divider that opens a new turn, before a user prompt.
pub(super) fn turn_rule() -> gtk::Widget {
    gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["turn-rule"])
        .margin_top(16)
        .margin_bottom(4)
        .build()
        .upcast()
}

pub(super) fn mono_label(text: &str, ctx: &markdown_view::Ctx) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(markdown_view::autolink(text, ctx))
        .use_markup(true)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        // Copyable, but never a focus target: focusing a selectable label
        // selects all its text, which reads as a stray highlight.
        .can_focus(false)
        .css_classes(["monospace", "caption"])
        .build();
    markdown_view::connect_links(&label);
    label
}
