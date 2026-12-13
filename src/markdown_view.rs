//! Rendering markdown as native GTK widgets: headings get `title-N` classes,
//! code blocks are framed monospace boxes, tables are grids, links open in
//! the browser. No webview, no GtkSourceView; just labels and boxes.

use std::cell::RefCell;
use std::path::Path;

use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use markdown::mdast::Node;

use crate::file_paths;

thread_local! {
    /// The cwd of the session being rendered; relative paths resolve
    /// against it. Set by the window before each render pass.
    static SESSION_CWD: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Points path resolution at the session's cwd for everything rendered
/// afterwards (markdown blocks, prompts, tool output).
pub fn set_session_cwd(cwd: &str) {
    SESSION_CWD.with(|c| *c.borrow_mut() = Some(cwd.to_string()));
}

fn session_cwd() -> Option<String> {
    SESSION_CWD.with(|c| c.borrow().clone())
}

/// Appends the rendered form of `source` to `container`.
pub fn render_into(container: &gtk::Box, source: &str) {
    let options = markdown::Options::gfm();
    let Ok(tree) = markdown::to_mdast(source, &options.parse) else {
        container.append(&paragraph(&autolink(source)));
        return;
    };
    for node in tree.children().map(Vec::as_slice).unwrap_or_default() {
        if let Some(widget) = block(node) {
            container.append(&widget);
        }
    }
}

/// One block-level node as a widget, or `None` for nodes we ignore.
/// Containers, prose leaves and code are split so each match stays small.
fn block(node: &Node) -> Option<gtk::Widget> {
    match node {
        Node::Blockquote(q) => Some(blockquote(q).upcast()),
        Node::List(list) => Some(self::list(list).upcast()),
        Node::Table(table) => Some(table_widget(table).upcast()),
        _ => leaf_block(node),
    }
}

/// Code blocks and rules; prose falls through to `text_block`.
fn leaf_block(node: &Node) -> Option<gtk::Widget> {
    match node {
        Node::Code(code) => Some(code_block(&code.value).upcast()),
        Node::ThematicBreak(_) => Some(gtk::Separator::new(gtk::Orientation::Horizontal).upcast()),
        _ => text_block(node),
    }
}

/// Paragraphs and headings. Raw HTML and definitions have no useful
/// visual form here.
fn text_block(node: &Node) -> Option<gtk::Widget> {
    match node {
        Node::Paragraph(p) => Some(paragraph(&inline_children(&p.children)).upcast()),
        Node::Heading(h) => Some(heading(h).upcast()),
        _ => None,
    }
}

/// A heading as a `title-N` label; depths beyond 4 clamp to `title-4`.
fn heading(h: &markdown::mdast::Heading) -> gtk::Label {
    let label = prose_label(&inline_children(&h.children));
    label.add_css_class(&format!("title-{}", h.depth.clamp(1, 4)));
    label
}

/// Nested blocks stacked inside an accent-ruled quote box.
fn blockquote(q: &markdown::mdast::Blockquote) -> gtk::Box {
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
    append_blocks(&inner, &q.children);
    inner.add_css_class("md-quote");
    inner
}

/// Appends the rendered form of every child block we understand.
fn append_blocks(container: &gtk::Box, children: &[Node]) {
    for child in children {
        if let Some(w) = block(child) {
            container.append(&w);
        }
    }
}

/// The bullet or number in front of a list item.
fn list_marker(ordered: bool, start: Option<u32>, index: usize) -> String {
    if ordered {
        format!("{}.", start.unwrap_or(1) + index as u32)
    } else {
        "•".to_string()
    }
}

/// A list: one marker-plus-body row per item, numbered when ordered.
fn list(list: &markdown::mdast::List) -> gtk::Box {
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for (i, item) in list.children.iter().enumerate() {
        let Node::ListItem(item) = item else { continue };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(
            &gtk::Label::builder()
                .label(list_marker(list.ordered, list.start, i))
                .valign(gtk::Align::Start)
                .css_classes(["dim-label"])
                .build(),
        );
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        append_blocks(&body, &item.children);
        row.append(&body);
        inner.append(&row);
    }
    inner.add_css_class("md-list");
    inner
}

/// A selectable, wrapping paragraph with Pango markup.
fn paragraph(markup: &str) -> gtk::Label {
    prose_label(markup)
}

/// The shared shape of headings and paragraphs: selectable, wrapping,
/// left-aligned Pango markup with clickable links.
fn prose_label(markup: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .wrap(true)
        .xalign(0.0)
        .selectable(true)
        .build();
    connect_links(&label);
    label
}

/// Opens activated links: http/https in the default browser, `hsv-file:`
/// mentions by revealing the file in the file manager. Anything else is
/// swallowed without launching anything.
pub fn connect_links(label: &gtk::Label) {
    label.connect_activate_link(|label, uri| {
        let window = label.root().and_downcast::<gtk::Window>();
        open_uri(uri, window.as_ref());
        glib::Propagation::Stop
    });
}

/// Dispatches one activated link to the browser or the file manager.
fn open_uri(uri: &str, window: Option<&gtk::Window>) {
    if is_web_url(uri) {
        gtk::UriLauncher::new(uri).launch(window, None::<&gio::Cancellable>, |_| {});
    } else if let Some(path) = uri.strip_prefix(FILE_SCHEME) {
        reveal_in_file_manager(Path::new(path), window);
    }
}

/// Internal scheme for existing local files; never appears in text.
const FILE_SCHEME: &str = "hsv-file:";

/// Reveals `path` in Finder/the file manager: files open their containing
/// folder with the file selected, directories open directly.
fn reveal_in_file_manager(path: &Path, _window: Option<&gtk::Window>) {
    // GTK's launchers go through the OpenURI portal, which needs a D-Bus
    // session bus — absent on stock macOS (no machine-id). Use the native
    // tools there; portals stay the default on Linux.
    #[cfg(target_os = "macos")]
    reveal_native_macos(path);
    #[cfg(not(target_os = "macos"))]
    {
        let file = gio::File::for_path(path);
        let launcher = gtk::FileLauncher::new(Some(&file));
        if path.is_dir() {
            launcher.launch(_window, None::<&gio::Cancellable>, |_| {});
        } else {
            launcher.open_containing_folder(_window, None::<&gio::Cancellable>, |_| {});
        }
    }
}

/// `open -R` reveals a file in Finder; directories open directly.
#[cfg(target_os = "macos")]
fn reveal_native_macos(path: &Path) {
    let _ = reveal_command(path).spawn();
}

/// The native reveal command: `open -R` selects a file in Finder;
/// directories open directly.
#[cfg(target_os = "macos")]
fn reveal_command(path: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("open");
    if !path.is_dir() {
        cmd.arg("-R");
    }
    cmd.arg(path);
    cmd
}

/// Whether `url` is a plain web URL we are willing to open.
pub fn is_web_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// A fenced code block: monospace text on a framed, tinted background.
fn code_block(code: &str) -> gtk::ScrolledWindow {
    let label = gtk::Label::builder()
        .label(code)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["monospace", "md-code"])
        .build();
    gtk::ScrolledWindow::builder()
        .child(&label)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .css_classes(["md-code-frame"])
        .build()
}

/// A GFM table as a grid of labels with a dim header row.
fn table_widget(table: &markdown::mdast::Table) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .column_spacing(16)
        .row_spacing(4)
        .css_classes(["md-table"])
        .build();
    for (r, row) in table.children.iter().enumerate() {
        let markdown::mdast::Node::TableRow(row) = row else {
            continue;
        };
        for (c, cell) in row.children.iter().enumerate() {
            let markdown::mdast::Node::TableCell(cell) = cell else {
                continue;
            };
            let mut classes = vec!["md-cell"];
            if r == 0 {
                classes.push("heading");
            }
            let cell_label = gtk::Label::builder()
                .label(inline_children(&cell.children))
                .use_markup(true)
                .wrap(true)
                .xalign(0.0)
                .css_classes(classes)
                .build();
            connect_links(&cell_label);
            grid.attach(&cell_label, c as i32, r as i32, 1, 1);
        }
    }
    grid
}

/// Inline nodes to Pango markup. Text is escaped; styling becomes tags.
fn inline_children(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        out.push_str(&inline(node));
    }
    out
}

fn inline(node: &Node) -> String {
    match node {
        Node::Text(t) => autolink(&t.value),
        Node::InlineCode(c) => format!("<tt>{}</tt>", code_span(&c.value)),
        Node::Strong(s) => format!("<b>{}</b>", inline_children(&s.children)),
        Node::Emphasis(e) => format!("<i>{}</i>", inline_children(&e.children)),
        Node::Delete(d) => format!("<s>{}</s>", inline_children(&d.children)),
        Node::Link(l) if is_web_url(&l.url) => format!(
            "<a href=\"{}\">{}</a>",
            escape(&l.url),
            link_children(&l.children)
        ),
        // Non-web schemes (file:, javascript:, …) render as plain text.
        Node::Link(l) => link_children(&l.children),
        Node::Break(_) => "\n".to_string(),
        Node::Image(i) => format!("<i>[image: {}]</i>", escape(&i.alt)),
        // Footnotes, HTML and the rest fall back to their children or text.
        other => match other.children() {
            Some(children) => inline_children(children),
            None => String::new(),
        },
    }
}

fn escape(text: &str) -> String {
    gtk::glib::markup_escape_text(text).to_string()
}

/// Code spans keep their monospace look, but a span that is exactly one
/// existing file path (optionally with `:line[:col]` or a `::item` tail)
/// becomes a link — models write paths in backticks constantly. Anything
/// else, including URLs, stays plain code.
fn code_span(code: &str) -> String {
    if let Some(cwd) = session_cwd() {
        let token = code.trim();
        // `src/sessions.rs::events()` → check `src/sessions.rs` only.
        let path_part = token.split("::").next().unwrap_or(token);
        let mentions = file_paths::mentions(path_part, Path::new(&cwd));
        if mentions.len() == 1 && mentions[0].start == 0 && mentions[0].end == path_part.len() {
            return format!(
                "<a href=\"{}{}\">{}</a>",
                FILE_SCHEME,
                escape(&mentions[0].resolved.to_string_lossy()),
                escape(code)
            );
        }
    }
    escape(code)
}

/// Link labels: styled like other inlines but never autolinked again,
/// since GFM already turns bare URLs inside them into nested links.
fn link_children(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        out.push_str(&match node {
            Node::Text(t) => escape(&t.value),
            other => inline(other),
        });
    }
    out
}

/// Turns bare http/https URLs and existing local file paths in plain text
/// into Pango links. Only ever called on `Text` nodes and raw tool output,
/// so code spans and code blocks stay untouched.
pub fn autolink(text: &str) -> String {
    // Merge URL and file-path candidates into one left-to-right scan so
    // neither kind can swallow the other (e.g. paths inside URLs).
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    let mut rest = text;
    let mut base = 0;
    while let Some(pos) = find_url_start(rest) {
        // Skip matches glued to a word, e.g. "xhttps://".
        let boundary = rest[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let end = url_end(&rest[pos..]);
        if boundary && end > 0 {
            let url = &rest[pos..pos + end];
            spans.push((
                base + pos,
                base + pos + end,
                format!("<a href=\"{0}\">{0}</a>", escape(url)),
            ));
            base += pos + end;
            rest = &rest[pos + end..];
        } else {
            base += pos + 4;
            rest = &rest[pos + 4..];
        }
    }
    if let Some(cwd) = session_cwd() {
        for m in file_paths::mentions(text, Path::new(&cwd)) {
            spans.push((
                m.start,
                m.end,
                format!(
                    "<a href=\"{}{}\">{}</a>",
                    FILE_SCHEME,
                    escape(&m.resolved.to_string_lossy()),
                    escape(&text[m.start..m.end])
                ),
            ));
        }
    }
    // Stable sort: on a tie the URL span (pushed first) wins.
    spans.sort_by_key(|&(start, ..)| start);
    let mut out = String::new();
    let mut cursor = 0;
    for (start, end, markup) in spans {
        // Overlaps lose to the earlier span (URLs come first on ties).
        if start < cursor {
            continue;
        }
        out.push_str(&escape(&text[cursor..start]));
        out.push_str(&markup);
        cursor = end;
    }
    out.push_str(&escape(&text[cursor..]));
    out
}

/// Next byte offset where an http(s):// URL begins, if any.
fn find_url_start(text: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(p) = text[from..].find("http") {
        let pos = from + p;
        if is_web_url(&text[pos..]) {
            return Some(pos);
        }
        from = pos + 4;
    }
    None
}

/// Length of the URL at the start of `text`: stops at whitespace and
/// trims trailing punctuation that likely belongs to the sentence.
fn url_end(text: &str) -> usize {
    let raw = text.find(char::is_whitespace).unwrap_or(text.len());
    file_paths::trim_trailing_punctuation(&text[..raw]).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    #[test]
    fn list_markers_number_from_the_lists_start_or_default_to_one() {
        // Arrange & Act
        let bullet = list_marker(false, None, 3);
        let from_one = list_marker(true, None, 0);
        let from_five = list_marker(true, Some(5), 2);

        // Assert
        assert_eq!(bullet, "•");
        assert_eq!(from_one, "1.");
        assert_eq!(from_five, "7.");
    }

    /// Inline markup of the first paragraph of `source`.
    fn para(source: &str) -> String {
        let tree = markdown::to_mdast(source, &markdown::Options::gfm().parse).unwrap();
        let Node::Root(root) = tree else {
            panic!("expected a root node")
        };
        let Node::Paragraph(p) = &root.children[0] else {
            panic!("expected a paragraph, got {:?}", root.children[0])
        };
        inline_children(&p.children)
    }

    /// A temp tree with `src/foo.rs`, registered as the session cwd;
    /// unregisters on drop so other tests don't inherit it.
    struct SessionTree(TempDir);
    impl SessionTree {
        fn new() -> Self {
            let dir = TempDir::new();
            dir.write("src/foo.rs", "fn main() {}");
            set_session_cwd(&dir.path().to_string_lossy());
            Self(dir)
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
        /// Escaped href for the fixture file, as it appears in links.
        fn foo_href(&self) -> String {
            escape(&self.path().join("src/foo.rs").to_string_lossy())
        }
    }
    impl Drop for SessionTree {
        fn drop(&mut self) {
            SESSION_CWD.with(|c| *c.borrow_mut() = None);
        }
    }

    #[test]
    fn inline_markup_escapes_and_styles() {
        // Arrange
        let source = "a < b **bold** `code` [link](https://x.y)";

        // Act
        let markup = para(source);

        // Assert
        assert_eq!(
            markup,
            "a &lt; b <b>bold</b> <tt>code</tt> <a href=\"https://x.y\">link</a>"
        );
    }

    #[test]
    fn inline_markup_covers_emphasis_deletes_breaks_and_images() {
        // Arrange: (source, expected markup) pairs.
        let cases = [
            ("*it* ~~gone~~", "<i>it</i> <s>gone</s>"),
            ("![alt text](pic.png)", "<i>[image: alt text]</i>"),
            // Hard break (two trailing spaces) becomes a newline.
            ("one  \ntwo", "one\ntwo"),
            // Styled link labels keep their styling; plain text is not
            // re-autolinked (GFM already links bare URLs inside labels itself).
            (
                "[**bold** label](https://a.b)",
                "<a href=\"https://a.b\"><b>bold</b> label</a>",
            ),
        ];

        for (source, expected) in cases {
            // Act
            let markup = para(source);

            // Assert
            assert_eq!(markup, expected, "{source}");
        }
    }

    #[test]
    fn is_web_url_accepts_only_http_schemes() {
        // Arrange: (url, accepted?) pairs.
        let cases = [
            ("http://x.y", true),
            ("https://x.y", true),
            ("HTTPS://x.y", false),
            ("ftp://x.y", false),
            ("file:///tmp/x", false),
            ("javascript:alert(1)", false),
            ("hsv-file:/tmp/x", false),
            ("", false),
        ];

        for (url, expected) in cases {
            // Act
            let accepted = is_web_url(url);

            // Assert
            assert_eq!(accepted, expected, "{url}");
        }
    }

    #[test]
    fn autolink_wraps_bare_urls_and_escapes() {
        // Arrange: (text, expected markup) pairs.
        let cases = [
            (
                "see https://x.y/a?b=1&c=2 now",
                "see <a href=\"https://x.y/a?b=1&amp;c=2\">https://x.y/a?b=1&amp;c=2</a> now",
            ),
            (
                "http://a.b and https://c.d",
                "<a href=\"http://a.b\">http://a.b</a> and <a href=\"https://c.d\">https://c.d</a>",
            ),
        ];

        for (text, expected) in cases {
            // Act
            let markup = autolink(text);

            // Assert
            assert_eq!(markup, expected, "{text}");
        }
    }

    #[test]
    fn autolink_trims_sentence_punctuation() {
        // Arrange: (text, expected markup) pairs.
        let cases = [
            (
                "go to https://x.y.",
                "go to <a href=\"https://x.y\">https://x.y</a>.",
            ),
            (
                "(see https://x.y)",
                "(see <a href=\"https://x.y\">https://x.y</a>)",
            ),
            // Balanced parens stay part of the URL.
            (
                "https://x.y/a_(b)",
                "<a href=\"https://x.y/a_(b)\">https://x.y/a_(b)</a>",
            ),
        ];

        for (text, expected) in cases {
            // Act
            let markup = autolink(text);

            // Assert
            assert_eq!(markup, expected, "{text}");
        }
    }

    #[test]
    fn autolink_ignores_non_web_and_glued_text() {
        // Arrange: texts that must pass through unchanged.
        let texts = ["ftp://x.y file:///tmp", "xhttps://x.y", "no urls here"];

        for text in texts {
            // Act
            let markup = autolink(text);

            // Assert
            assert_eq!(markup, text);
        }
    }

    #[test]
    fn code_spans_are_not_linkified() {
        // Arrange
        let source = "`https://x.y` and https://x.y";

        // Act
        let markup = para(source);

        // Assert
        assert_eq!(
            markup,
            "<tt>https://x.y</tt> and <a href=\"https://x.y\">https://x.y</a>"
        );
    }

    #[test]
    fn code_spans_that_are_exactly_one_existing_path_become_links() {
        // Arrange
        let tree = SessionTree::new();
        let href = tree.foo_href();

        for code in ["src/foo.rs", "src/foo.rs:42", "src/foo.rs::main"] {
            // Act
            let markup = para(&format!("`{code}`"));

            // Assert
            assert_eq!(
                markup,
                format!("<tt><a href=\"hsv-file:{href}\">{code}</a></tt>")
            );
        }

        // Act: missing paths and mixed content stay plain code.
        let missing = code_span("src/missing.rs");
        let mixed = code_span("cat src/foo.rs");

        // Assert
        assert_eq!(missing, "src/missing.rs");
        assert_eq!(mixed, "cat src/foo.rs");
    }

    #[test]
    fn autolink_links_existing_paths_and_keeps_missing_ones_plain() {
        // Arrange
        let tree = SessionTree::new();
        let href = tree.foo_href();

        // Act
        let linked = autolink("fixed src/foo.rs:42 today");
        let missing = autolink("src/missing.rs stays plain");
        // URLs win over path-looking tails.
        let url_wins = autolink("https://x.y/src/foo.rs");

        // Assert
        assert_eq!(
            linked,
            format!("fixed <a href=\"hsv-file:{href}\">src/foo.rs:42</a> today")
        );
        assert_eq!(missing, "src/missing.rs stays plain");
        assert_eq!(
            url_wins,
            "<a href=\"https://x.y/src/foo.rs\">https://x.y/src/foo.rs</a>"
        );
    }

    #[test]
    fn urls_and_paths_coexist_left_to_right() {
        // Arrange
        let tree = SessionTree::new();
        let href = tree.foo_href();

        // Act
        let markup = autolink("see https://x.y/a and src/foo.rs done");

        // Assert
        assert_eq!(
            markup,
            format!(
                "see <a href=\"https://x.y/a\">https://x.y/a</a> and \
                 <a href=\"hsv-file:{href}\">src/foo.rs</a> done"
            )
        );
    }

    #[test]
    fn non_web_links_render_as_plain_text() {
        // Arrange
        let source = "[click](javascript:alert(1)) [ok](https://x.y)";

        // Act
        let markup = para(source);

        // Assert
        assert_eq!(markup, "click <a href=\"https://x.y\">ok</a>");
    }
}

/// Widget-level tests: need GTK, so they run on Linux CI (under Xvfb)
/// and skip on macOS worker threads or headless runners without a display.
#[cfg(test)]
mod widget_tests {
    use super::*;
    use crate::test_util::{TempDir, with_gtk};

    /// Every label under `widget`, depth-first in child order.
    fn labels(widget: &gtk::Widget) -> Vec<gtk::Label> {
        let mut out = Vec::new();
        if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
            out.push(label);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            out.extend(labels(&c));
            child = c.next_sibling();
        }
        out
    }

    /// Renders `source` into a fresh box and returns it.
    fn rendered(source: &str) -> gtk::Box {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        render_into(&container, source);
        container
    }

    /// The n-th child of a box as a widget.
    fn child_at(container: &gtk::Box, index: i32) -> gtk::Widget {
        let mut child = container.first_child().expect("a child");
        for _ in 0..index {
            child = child.next_sibling().expect("another child");
        }
        child
    }

    /// One of every block kind we render, plus raw HTML we ignore.
    const EVERY_BLOCK: &str = concat!(
        "# Title\n\n",
        "plain **bold** text\n\n",
        "> quoted prose\n\n",
        "- first\n- second\n\n",
        "3. three\n4. four\n\n",
        "| h1 | h2 |\n| -- | -- |\n| a | b |\n\n",
        "```rust\nfn main() {}\n```\n\n",
        "---\n\n",
        "<div>raw html</div>\n",
    );

    #[test]
    fn render_into_builds_native_widgets_for_every_block_kind() {
        with_gtk(move || {
            // Act: one of every block we render, plus HTML we ignore.
            let container = rendered(EVERY_BLOCK);
            let mut kids = Vec::new();
            let mut c = container.first_child();
            while let Some(w) = c {
                kids.push(w.clone());
                c = w.next_sibling();
            }
            let all = labels(&container.clone().upcast());
            let texts: Vec<String> = all.iter().map(|l| l.label().to_string()).collect();
            // One report for any failing check; written straight to fd 2
            // so it survives CI log capture.
            let dump = format!(
                "kids: {:?}\nlabels: {texts:?}\n",
                kids.iter()
                    .map(|w| w.type_().name().to_string())
                    .collect::<Vec<_>>()
            );
            let check = |ok: bool, what: &str| {
                if !ok {
                    use std::io::Write;
                    let _ = std::fs::File::options()
                        .write(true)
                        .open("/dev/stderr")
                        .and_then(|mut f| {
                            f.write_all(format!("FAILED CHECK: {what}\n{dump}").as_bytes())
                        });
                    panic!("failed check: {what}\n{dump}");
                }
            };

            // Assert by role, not position: markdown parser versions may
            // split raw HTML differently, so find each widget by kind.
            check(
                all.iter()
                    .any(|l| l.label() == "Title" && l.has_css_class("title-1")),
                "title heading",
            );
            check(
                texts.iter().any(|t| t == "plain <b>bold</b> text"),
                "paragraph markup",
            );
            check(
                kids.iter().any(|w| w.has_css_class("md-quote")),
                "blockquote box",
            );
            check(
                kids.iter().filter(|w| w.has_css_class("md-list")).count() == 2,
                "two lists",
            );
            check(
                texts.iter().any(|t| t == "3.") && texts.iter().any(|t| t == "4."),
                "ordered markers",
            );
            let table = kids
                .iter()
                .find_map(|w| w.clone().downcast::<gtk::Grid>().ok());
            check(table.is_some(), "table grid");
            let table = table.unwrap();
            check(table.has_css_class("md-table"), "table css class");
            let cells = labels(&table.upcast());
            check(
                !cells.is_empty() && cells[0].has_css_class("heading"),
                "header cell class",
            );
            check(
                cells
                    .iter()
                    .any(|l| l.label() == "b" && !l.has_css_class("heading")),
                "body cell class",
            );
            let code = kids
                .iter()
                .find_map(|w| w.clone().downcast::<gtk::ScrolledWindow>().ok());
            check(code.is_some(), "code frame");
            let code = code.unwrap();
            check(code.has_css_class("md-code-frame"), "code frame css class");
            // GTK versions differ in how a ScrolledWindow wraps its child
            // (directly or through a viewport), so walk the whole subtree.
            let code_labels = labels(&code.clone().upcast());
            check(
                code_labels.iter().any(|l| l.label() == "fn main() {}"),
                &format!(
                    "code label text; child {:?}, labels {:?}",
                    code.child().map(|c| c.type_().name().to_string()),
                    code_labels
                        .iter()
                        .map(|l| l.label().to_string())
                        .collect::<Vec<_>>()
                ),
            );
            check(
                kids.iter().any(|w| w.is::<gtk::Separator>()),
                "thematic break",
            );
            check(
                !texts.iter().any(|t| t.contains("raw html")),
                "raw html ignored",
            );
        });
    }

    #[test]
    fn deep_headings_clamp_to_title_4_and_bullets_dot_the_list() {
        with_gtk(move || {
            // Arrange & Act
            let container = rendered("###### deep\n\n* dot\n");

            // Assert
            let heading = child_at(&container, 0).downcast::<gtk::Label>().unwrap();
            assert!(heading.has_css_class("title-4"));
            let list_labels = labels(&child_at(&container, 1));
            assert_eq!(list_labels[0].label(), "•");
        });
    }

    #[test]
    fn inline_fallbacks_cover_footnotes_html_and_definitions() {
        with_gtk(move || {
            // Arrange: a footnote reference keeps its label text; inline HTML
            // and definition nodes have no visual form.
            let source = "see [^note] and <b>raw</b> tail\n\n[^note]: the note\n";

            // Act
            let container = rendered(source);

            // Assert: the paragraph renders, the definition adds no widget.
            let paragraph = child_at(&container, 0).downcast::<gtk::Label>().unwrap();
            // Footnote references and inline HTML have no visual form;
            // the surrounding text survives.
            assert_eq!(paragraph.label(), "see  and raw tail");
            assert!(child_at(&container, 0).next_sibling().is_none());
        });
    }

    #[test]
    fn activated_links_stop_propagation_for_every_scheme() {
        with_gtk(move || {
            // Arrange: a label with the shared link handler.
            let label = gtk::Label::new(None);
            connect_links(&label);

            // Act & Assert: unknown schemes are swallowed without launching.
            let stopped = label.emit_by_name::<bool>("activate-link", &[&"javascript:alert(1)"]);
            assert!(stopped);
            // Web and file schemes take their launcher branches and still stop.
            for uri in ["https://example.invalid/", "hsv-file:/nonexistent/hsv"] {
                let stopped = label.emit_by_name::<bool>("activate-link", &[&uri]);
                assert!(stopped, "{uri}");
            }
        });
    }

    #[test]
    fn open_uri_reveals_files_and_directories() {
        with_gtk(move || {
            // Arrange
            let dir = TempDir::new();
            let file = dir.write("shown.txt", "hello");

            // Act & Assert: both branches dispatch without panicking; the
            // launch itself is asynchronous and best-effort.
            open_uri(&format!("{FILE_SCHEME}{}", file.display()), None);
            open_uri(&format!("{FILE_SCHEME}{}", dir.path().display()), None);
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reveal_selects_files_but_opens_directories() {
        // Arrange
        let dir = TempDir::new();
        let file = dir.write("shown.txt", "hello");

        // Act
        let file_cmd = reveal_command(&file);
        let dir_cmd = reveal_command(dir.path());

        // Assert
        assert_eq!(file_cmd.get_program(), "open");
        let args: Vec<_> = file_cmd.get_args().collect();
        assert_eq!(args, [std::ffi::OsStr::new("-R"), file.as_os_str()]);
        let args: Vec<_> = dir_cmd.get_args().collect();
        assert_eq!(args, [dir.path().as_os_str()]);
    }
}
