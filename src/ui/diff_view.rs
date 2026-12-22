//! Renders file edits as summary-first unified diffs: a fold whose title
//! carries the file and +/− counts, opening to tinted diff lines. Built on
//! the headless `edit_diff` data; no parsing happens here.

use std::fmt::Write as _;
use std::path::Path;

use gtk4 as gtk;
use gtk4::prelude::*;

use rappel::edit_diff::{ChangeKind, DiffKind, DiffLine, FileDiff};
use rappel::sessions;
use rappel::transcript;

use crate::ui::highlight::Scheme;
use crate::ui::markdown_view::{self, Ctx};
use crate::ui::tool_view;

/// Secondary gray for elapsed-time figures in fold titles.
const DURATION_GRAY: &str = "#8a8a8a";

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

/// "Edited src/x.rs · +12 −3" as a markup label, counts tinted.
fn header(diff: &FileDiff, ctx: &Ctx) -> gtk::Label {
    let verb = match diff.kind {
        ChangeKind::Edited => "Edited",
        ChangeKind::Created => "Created",
        ChangeKind::Deleted => "Deleted",
    };
    let path = markdown_view::escape(&short_path(&diff.path, ctx));
    let mut markup = format!("<b>{verb} {path}</b>");
    if diff.added > 0 || diff.removed > 0 {
        let (green, red) = palette(ctx.scheme());
        let _ = write!(
            markup,
            "  <span foreground=\"{green}\">+{}</span> <span foreground=\"{red}\">−{}</span>",
            diff.added, diff.removed
        );
    }
    markdown_view::caption_label(&markup)
}

/// The diff lines as monospace markup on a framed card, previewed and
/// expanded by the same "Show all" card as tool output. An empty diff
/// keeps a placeholder note instead of lines.
fn diff_box(diff: &FileDiff, scheme: Scheme) -> gtk::Widget {
    let (added, removed) = palette(scheme);
    let lines: Vec<String> = if diff.lines.is_empty() {
        let note = if diff.kind == ChangeKind::Deleted {
            "(file deleted)"
        } else {
            "(no content)"
        };
        vec![format!("<i>{note}</i>")]
    } else {
        diff.lines
            .iter()
            .map(|l| diff_line_markup(l, added, removed))
            .collect()
    };
    tool_view::preview_card(lines, &["monospace", "md-code"], &["md-code-frame", "card"])
}

/// One diff line as tinted Pango markup: +added green, −removed red.
fn diff_line_markup(line: &DiffLine, added: &str, removed: &str) -> String {
    let (marker, color) = match line.kind {
        DiffKind::Added => ("+", Some(added)),
        DiffKind::Removed => ("-", Some(removed)),
        DiffKind::Context => (" ", None),
    };
    let body = format!("{marker}{}", markdown_view::escape(&line.text));
    match color {
        Some(c) => format!("<span foreground=\"{c}\">{body}</span>"),
        None => body,
    }
}

/// GitHub-like add/remove greens and reds, legible in each scheme.
fn palette(scheme: Scheme) -> (&'static str, &'static str) {
    match scheme {
        Scheme::Light => ("#1a7f37", "#cf222e"),
        Scheme::Dark => ("#3fb950", "#f85149"),
    }
}

/// The call fold's title as markup: tool, file(s), tinted +/− totals and
/// a gray duration. Avoids the raw `key_arg`, which for apply_patch is the
/// whole patch text.
pub fn call_title(name: &str, diffs: &[FileDiff], duration_ms: Option<i64>, ctx: &Ctx) -> String {
    let mut label = format!("⚙ {}", markdown_view::escape(name));
    let target = if diffs.len() == 1 {
        short_path(&diffs[0].path, ctx)
    } else {
        format!("{} files", diffs.len())
    };
    if !target.is_empty() {
        let _ = write!(label, " · {}", markdown_view::escape(&target));
    }
    let added: usize = diffs.iter().map(|d| d.added).sum();
    let removed: usize = diffs.iter().map(|d| d.removed).sum();
    if added > 0 || removed > 0 {
        let (green, red) = palette(ctx.scheme());
        let _ = write!(
            label,
            " · <span foreground=\"{green}\">+{added}</span> <span foreground=\"{red}\">−{removed}</span>"
        );
    }
    if let Some(ms) = duration_ms {
        let _ = write!(label, " · {}", duration_span(ms));
    }
    label
}

/// Elapsed time as a secondary-gray markup span, shared by all call titles.
pub fn duration_span(ms: i64) -> String {
    format!(
        "<span foreground=\"{DURATION_GRAY}\">{}</span>",
        transcript::human_ms(ms)
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::with_gtk;
    use rappel::edit_diff;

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
    fn call_title_tints_counts_and_grays_duration() {
        let ctx = Ctx::new("/proj");
        let d = diff("/proj/src/a.rs", 12, 3);
        let title = call_title("edit", &[d], Some(40_000), &ctx);
        assert!(title.starts_with("⚙ edit · src/a.rs · "));
        assert!(title.contains("<span foreground=\"#1a7f37\">+12</span>"));
        assert!(title.contains("<span foreground=\"#cf222e\">−3</span>"));
        assert!(title.contains("<span foreground=\"#8a8a8a\">40s</span>"));
    }

    #[test]
    fn call_title_multi_file_counts_files_and_totals() {
        let ctx = Ctx::new("/proj");
        let diffs = [diff("/proj/a", 1, 0), diff("/proj/b", 2, 1)];
        let title = call_title("apply_patch", &diffs, None, &ctx);
        assert!(title.contains("2 files"));
        assert!(title.contains(">+3</span>"));
        assert!(title.contains(">−1</span>"));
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

    #[test]
    fn long_diff_previews_twenty_lines_then_offers_show_all() {
        with_gtk(move || {
            let ctx = Ctx::new("/proj");
            let lines = (0..25)
                .map(|i| DiffLine {
                    kind: DiffKind::Added,
                    text: format!("line {i}"),
                })
                .collect();
            let d = FileDiff {
                path: "/proj/big.rs".into(),
                kind: ChangeKind::Created,
                lines,
                added: 25,
                removed: 0,
            };
            let widget = render(&[d], &ctx);
            let kids = descendants(&widget);
            // The preview label holds 20 lines; a button offers the rest.
            let diff_label = kids
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .find(|l| l.label().contains("line 0"))
                .expect("a diff label");
            assert_eq!(diff_label.label().lines().count(), 20);
            let button = kids
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Button>())
                .find(|b| b.label().as_deref() == Some("Show all · 5 more lines"))
                .expect("a show-all button");
            // Activating reveals all 25 lines and hides the button.
            button.emit_clicked();
            assert_eq!(diff_label.label().lines().count(), 25);
            assert!(!button.is_visible());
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
