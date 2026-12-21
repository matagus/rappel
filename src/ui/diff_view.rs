//! Renders file edits as summary-first unified diffs: a fold whose title
//! carries the file and +/− counts, opening to tinted diff lines. Built on
//! the headless `edit_diff` data; no parsing happens here.

use std::fmt::Write as _;
use std::path::Path;

use gtk4 as gtk;
use gtk4::prelude::*;

use rappel::edit_diff::{ChangeKind, DiffKind, FileDiff};
use rappel::sessions;
use rappel::transcript;

use crate::ui::highlight::Scheme;
use crate::ui::markdown_view::Ctx;

/// Tallest a diff box grows before it scrolls, so a huge write cannot
/// balloon the reader; small diffs still show in full.
const MAX_DIFF_HEIGHT: i32 = 420;

/// The stacked per-file diffs for one edit/write/apply_patch call.
pub fn render(diffs: &[FileDiff], ctx: &Ctx) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 12);
    for diff in diffs {
        outer.append(&file_section(diff, ctx));
    }
    outer.upcast()
}

/// One file: a bold verb+path header with counts, then the tinted diff.
fn file_section(diff: &FileDiff, ctx: &Ctx) -> gtk::Widget {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
    section.append(&header(diff, ctx));
    section.append(&diff_box(diff, ctx.scheme()));
    section.upcast()
}

/// "Edited src/x.rs · +12 −3" as a markup label.
fn header(diff: &FileDiff, ctx: &Ctx) -> gtk::Label {
    let verb = match diff.kind {
        ChangeKind::Edited => "Edited",
        ChangeKind::Created => "Created",
        ChangeKind::Deleted => "Deleted",
    };
    let path = escape(&short_path(&diff.path, ctx));
    let mut markup = format!("<b>{verb} {path}</b>");
    if diff.added > 0 || diff.removed > 0 {
        let _ = write!(
            markup,
            "  <span alpha=\"65%\">+{} −{}</span>",
            diff.added, diff.removed
        );
    }
    gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["caption"])
        .build()
}

/// The diff lines as monospace markup on a framed, scrollable card.
fn diff_box(diff: &FileDiff, scheme: Scheme) -> gtk::ScrolledWindow {
    let (added, removed) = palette(scheme);
    let markup = if diff.lines.is_empty() {
        let note = if diff.kind == ChangeKind::Deleted {
            "(file deleted)"
        } else {
            "(no content)"
        };
        format!("<i>{note}</i>")
    } else {
        diff.lines
            .iter()
            .map(|line| {
                let (marker, color) = match line.kind {
                    DiffKind::Added => ("+", Some(added)),
                    DiffKind::Removed => ("-", Some(removed)),
                    DiffKind::Context => (" ", None),
                };
                let body = format!("{marker}{}", escape(&line.text));
                match color {
                    Some(c) => format!("<span foreground=\"{c}\">{body}</span>"),
                    None => body,
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let label = gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .xalign(0.0)
        .selectable(true)
        // Copyable, but never a focus target (same rule as code blocks).
        .can_focus(false)
        .css_classes(["monospace", "md-code"])
        .build();
    gtk::ScrolledWindow::builder()
        .child(&label)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .max_content_height(MAX_DIFF_HEIGHT)
        .css_classes(["md-code-frame", "card"])
        .build()
}

/// GitHub-like add/remove greens and reds, legible in each scheme.
fn palette(scheme: Scheme) -> (&'static str, &'static str) {
    match scheme {
        Scheme::Light => ("#1a7f37", "#cf222e"),
        Scheme::Dark => ("#3fb950", "#f85149"),
    }
}

/// The call fold's title: tool, file(s), +/− totals and duration. Avoids
/// the raw `key_arg`, which for apply_patch is the whole patch text.
pub fn call_title(name: &str, diffs: &[FileDiff], duration_ms: Option<i64>, ctx: &Ctx) -> String {
    let mut label = format!("⚙ {name}");
    let target = if diffs.len() == 1 {
        short_path(&diffs[0].path, ctx)
    } else {
        format!("{} files", diffs.len())
    };
    if !target.is_empty() {
        let _ = write!(label, " · {target}");
    }
    let added: usize = diffs.iter().map(|d| d.added).sum();
    let removed: usize = diffs.iter().map(|d| d.removed).sum();
    if added > 0 || removed > 0 {
        let _ = write!(label, " · +{added} −{removed}");
    }
    if let Some(ms) = duration_ms {
        let _ = write!(label, " · {}", transcript::human_ms(ms));
    }
    label
}

/// A path relative to the session cwd when possible, else tilde-shortened.
pub fn short_path(path: &str, ctx: &Ctx) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(cwd) = ctx.cwd()
        && let Ok(rel) = Path::new(path).strip_prefix(cwd)
    {
        return rel.to_string_lossy().into_owned();
    }
    sessions::tilde_path(path)
}

fn escape(text: &str) -> String {
    gtk4::glib::markup_escape_text(text).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::with_gtk;
    use rappel::edit_diff::{self, DiffLine};

    fn diff(path: &str, added: usize, removed: usize) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            kind: ChangeKind::Edited,
            lines: vec![DiffLine {
                kind: DiffKind::Added,
                text: "x".into(),
            }],
            added,
            removed,
        }
    }

    #[test]
    fn call_title_single_file_shows_path_counts_and_duration() {
        let ctx = Ctx::new("/proj");
        let d = diff("/proj/src/a.rs", 12, 3);
        let title = call_title("edit", &[d], Some(40_000), &ctx);
        assert_eq!(title, "⚙ edit · src/a.rs · +12 −3 · 40s");
    }

    #[test]
    fn call_title_multi_file_counts_files_and_totals() {
        let ctx = Ctx::new("/proj");
        let diffs = [diff("/proj/a", 1, 0), diff("/proj/b", 2, 1)];
        let title = call_title("apply_patch", &diffs, None, &ctx);
        assert_eq!(title, "⚙ apply_patch · 2 files · +3 −1");
    }

    #[test]
    fn short_path_relativizes_then_tildes() {
        let ctx = Ctx::new("/proj");
        assert_eq!(short_path("/proj/src/a.rs", &ctx), "src/a.rs");
        assert_eq!(short_path("/elsewhere/f", &ctx), "/elsewhere/f");
        assert_eq!(short_path("", &ctx), "");
    }

    #[test]
    fn render_builds_a_header_and_diff_card_per_file() {
        with_gtk(move || {
            let ctx = Ctx::new("/proj");
            let args = r#"{"path":"/proj/a.rs","edits":[{"oldText":"old","newText":"new"}]}"#;
            let diffs = edit_diff::file_diffs("edit", args);
            let widget = render(&diffs, &ctx);
            let labels = descendants(&widget)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .collect::<Vec<_>>();
            // Header names the file; the diff card carries +new and -old.
            assert!(labels.iter().any(|l| l.contains("Edited a.rs")));
            assert!(
                labels
                    .iter()
                    .any(|l| l.contains("+new") && l.contains("-old"))
            );
        });
    }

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
}
