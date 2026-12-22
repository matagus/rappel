//! Tool-specific result renderers: file reads as highlighted, numbered
//! code; shell output as a terminal panel; search/file listings as
//! clickable, body-size monospace. Falls back to the reader's generic
//! output for anything else. Presentation only — parsing helpers here are
//! pure and unit-tested without a display.

use std::fmt::Write as _;
use std::path::Path;

use gtk4 as gtk;
use gtk4::prelude::*;
use serde_json::Value;

use rappel::transcript;

use crate::ui::diff_view::short_path;
use crate::ui::highlight;
use crate::ui::markdown_view::{self, Ctx};

/// Lines shown before a "Show all" button reveals the rest, matching the
/// diff box so long results stay scannable.
const PREVIEW_LINES: usize = 20;

/// Dispatches a successful call's output to its specialized renderer, or
/// `None` when the generic output widget should handle it.
pub fn result_widget(call: &transcript::Call, ctx: &Ctx) -> Option<gtk::Widget> {
    let lower = call.call.name.to_ascii_lowercase();
    if lower == "read" {
        return read_widget(call, ctx);
    }
    if is_command_tool(&lower) {
        return bash_widget(call, ctx);
    }
    if matches!(lower.as_str(), "grep" | "find" | "ls" | "glob") {
        return listing_widget(call, ctx);
    }
    None
}

/// Tools whose key argument is a shell command, set in monospace.
pub fn is_command_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["bash", "shell", "exec", "terminal"]
        .iter()
        .any(|t| lower.contains(t))
}

/// A file read: a path header plus syntax-highlighted, numbered code.
fn read_widget(call: &transcript::Call, ctx: &Ctx) -> Option<gtk::Widget> {
    if call.output.is_empty() {
        return None;
    }
    let args: Value = serde_json::from_str(&call.call.args_json).unwrap_or(Value::Null);
    let path = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let (numbers, content) = parse_read_output(&call.output, offset);
    let highlighted =
        highlight::highlight_lines(&content.join("\n"), lang_for_path(path), ctx.scheme());
    let width = numbers.last().copied().unwrap_or(1).to_string().len();
    let lines: Vec<String> = numbers
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let code = highlighted.get(i).cloned().unwrap_or_default();
            format!("<span alpha=\"45%\">{n:>width$}</span>  {code}")
        })
        .collect();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    outer.append(&read_header(path, &numbers, ctx));
    outer.append(&preview_card(
        lines,
        &["monospace", "md-code"],
        &["md-code-frame", "card"],
    ));
    Some(outer.upcast())
}

/// "Read src/x.rs · lines 1–40" as a markup label.
fn read_header(path: &str, numbers: &[usize], ctx: &Ctx) -> gtk::Label {
    let mut markup = format!("<b>Read {}</b>", escape(&short_path(path, ctx)));
    if let (Some(first), Some(last)) = (numbers.first(), numbers.last()) {
        let _ = write!(markup, "  <span alpha=\"65%\">lines {first}–{last}</span>");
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

/// Shell output as a terminal panel: monospace on a dark tinted card.
fn bash_widget(call: &transcript::Call, _ctx: &Ctx) -> Option<gtk::Widget> {
    if call.output.is_empty() {
        return None;
    }
    let lines: Vec<String> = call.output.lines().map(|l| escape(l).to_string()).collect();
    Some(preview_card(
        lines,
        &["monospace", "tool-terminal-text"],
        &["tool-terminal"],
    ))
}

/// Search matches and file listings: body-size monospace with clickable
/// paths (autolink resolves existing files against the session cwd).
fn listing_widget(call: &transcript::Call, ctx: &Ctx) -> Option<gtk::Widget> {
    if call.output.is_empty() {
        return None;
    }
    let lines: Vec<String> = call
        .output
        .lines()
        .map(|l| markdown_view::autolink(l, ctx))
        .collect();
    Some(preview_card(lines, &["monospace"], &["card"]))
}

/// A monospace card that grows to its content (up to PREVIEW_LINES) and
/// hides the rest behind a "Show all" button, like tool output and diffs.
fn preview_card(lines: Vec<String>, label_css: &[&str], frame_css: &[&str]) -> gtk::Widget {
    let label = gtk::Label::builder()
        .use_markup(true)
        .xalign(0.0)
        .selectable(true)
        // Copyable, but never a focus target (same rule as code blocks).
        .can_focus(false)
        .css_classes(label_css.to_vec())
        .build();
    let shown = PREVIEW_LINES.min(lines.len());
    label.set_label(&lines[..shown].join("\n"));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&label)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .css_classes(frame_css.to_vec())
        .build();
    let hidden = lines.len() - shown;
    if hidden == 0 {
        return scroll.upcast();
    }
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    outer.append(&scroll);
    let more = gtk::Button::builder()
        .label(format!("Show all · {hidden} more lines"))
        .css_classes(["flat", "caption"])
        .halign(gtk::Align::Start)
        .build();
    {
        let label2 = label.clone();
        let more2 = more.clone();
        let full = lines.join("\n");
        more.connect_clicked(move |_| {
            label2.set_label(&full);
            more2.set_visible(false);
        });
    }
    outer.append(&more);
    outer.upcast()
}

/// Splits read output into line numbers and code. Claude prefixes each
/// line with `NNN→` (or `NNN\t`); Pi returns raw text, numbered from the
/// call's `offset`.
fn parse_read_output(output: &str, offset: usize) -> (Vec<usize>, Vec<String>) {
    let raw: Vec<&str> = output.lines().collect();
    let numbered = raw
        .iter()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| parse_numbered_line(l).is_some());
    let mut numbers = Vec::new();
    let mut content = Vec::new();
    let mut next = offset + 1;
    for line in raw {
        if numbered && let Some((n, code)) = parse_numbered_line(line) {
            numbers.push(n);
            content.push(code.to_string());
            next = n + 1;
        } else {
            numbers.push(next);
            content.push(line.to_string());
            next += 1;
        }
    }
    (numbers, content)
}

/// One Claude-style `NNN→code` (or `NNN\tcode`) line.
fn parse_numbered_line(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let rest = &trimmed[digits.len()..];
    let code = rest.strip_prefix('→').or_else(|| rest.strip_prefix('\t'))?;
    Some((digits.parse().ok()?, code))
}

/// A syntax token for a file extension, for highlighting reads.
fn lang_for_path(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    let token = match ext.as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" => "typescript",
        "jsx" => "jsx",
        "tsx" => "tsx",
        "md" | "markdown" => "markdown",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "sh" | "bash" | "zsh" => "bash",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" => "cpp",
        "java" => "java",
        "go" => "go",
        "rb" => "ruby",
        "php" => "php",
        "sql" => "sql",
        "xml" => "xml",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "scala" => "scala",
        "hs" => "haskell",
        "lua" => "lua",
        _ => return None,
    };
    Some(token)
}

fn escape(text: &str) -> String {
    gtk4::glib::markup_escape_text(text).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::with_gtk;
    use rappel::sessions::ToolCall;

    fn call(name: &str, args: &str, output: &str) -> transcript::Call {
        transcript::Call {
            call: ToolCall {
                id: "c1".into(),
                name: name.into(),
                key_arg: String::new(),
                args_json: args.into(),
                timestamp: 0,
            },
            output: output.into(),
            is_error: false,
            answered: true,
            duration_ms: None,
        }
    }

    #[test]
    fn parse_numbered_line_reads_arrow_and_tab_forms() {
        assert_eq!(
            parse_numbered_line("     1→import os"),
            Some((1, "import os"))
        );
        assert_eq!(parse_numbered_line("12\tcode"), Some((12, "code")));
        assert_eq!(parse_numbered_line("plain text"), None);
        assert_eq!(parse_numbered_line("→ no number"), None);
    }

    #[test]
    fn parse_read_output_keeps_claude_numbers() {
        let out = "     1→a\n     2→b\n     3→c";
        let (nums, content) = parse_read_output(out, 0);
        assert_eq!(nums, vec![1, 2, 3]);
        assert_eq!(content, vec!["a", "b", "c"]);
    }

    #[test]
    fn parse_read_output_numbers_pi_raw_from_offset() {
        let (nums, content) = parse_read_output("x\ny", 9);
        assert_eq!(nums, vec![10, 11]);
        assert_eq!(content, vec!["x", "y"]);
    }

    #[test]
    fn lang_for_path_maps_extensions_and_unknowns() {
        assert_eq!(lang_for_path("a/b.rs"), Some("rust"));
        assert_eq!(lang_for_path("x.PY"), Some("python"));
        assert_eq!(lang_for_path("notes.txt"), None);
        assert_eq!(lang_for_path("noext"), None);
    }

    #[test]
    fn is_command_tool_matches_shell_families() {
        assert!(is_command_tool("bash"));
        assert!(is_command_tool("Bash"));
        assert!(is_command_tool("local_shell"));
        assert!(is_command_tool("container.exec"));
        assert!(!is_command_tool("read"));
    }

    #[test]
    fn result_widget_dispatches_by_tool_name() {
        with_gtk(move || {
            let ctx = Ctx::new("/proj");
            assert!(
                result_widget(
                    &call("read", r#"{"path":"/proj/a.rs"}"#, "fn main() {}"),
                    &ctx
                )
                .is_some()
            );
            assert!(
                result_widget(&call("bash", r#"{"command":"ls"}"#, "file.txt"), &ctx).is_some()
            );
            assert!(result_widget(&call("grep", r#"{"pattern":"x"}"#, "a.rs:1:x"), &ctx).is_some());
            assert!(result_widget(&call("web_search", "{}", "results"), &ctx).is_none());
            assert!(result_widget(&call("read", "{}", ""), &ctx).is_none());
        });
    }

    #[test]
    fn read_widget_numbers_and_highlights_the_file() {
        with_gtk(move || {
            let ctx = Ctx::new("/proj");
            let c = call(
                "read",
                r#"{"path":"/proj/a.rs"}"#,
                "fn main() {}\nlet x = 1;",
            );
            let widget = read_widget(&c, &ctx).expect("a read widget");
            let labels = descendants(&widget)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Label>().ok())
                .map(|l| l.label().to_string())
                .collect::<Vec<_>>();
            assert!(labels.iter().any(|l| l.contains("Read a.rs")));
            // The code label carries a numbered gutter and highlighted code.
            assert!(
                labels
                    .iter()
                    .any(|l| l.contains("1") && l.contains("fn main"))
            );
        });
    }

    #[test]
    fn bash_widget_uses_a_terminal_panel() {
        with_gtk(move || {
            let ctx = Ctx::new("/proj");
            let c = call("bash", r#"{"command":"ls"}"#, "file.txt");
            let widget = bash_widget(&c, &ctx).expect("a bash widget");
            let has_terminal = descendants(&widget)
                .iter()
                .any(|w| w.has_css_class("tool-terminal"));
            assert!(has_terminal);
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
