//! Markdown → native GTK widgets (labels, boxes, grids). No webview.

use std::path::{Path, PathBuf};

use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use markdown::mdast::Node;

use rappel::file_paths;
use rappel::sessions::PromptImage;

use crate::ui::highlight::{self, Scheme};

/// The session rendering resolves local paths against, plus the palette
/// for highlighted code. Passed explicitly through the pipeline instead
/// of hidden thread-local state, so rendering is data-in → widgets-out
/// with no global setup or teardown.
#[derive(Debug, Clone)]
pub struct Ctx {
    cwd: Option<PathBuf>,
    scheme: Scheme,
}

impl Default for Ctx {
    fn default() -> Self {
        Self {
            cwd: None,
            scheme: Scheme::Light,
        }
    }
}

impl Ctx {
    /// A context for a session's working directory.
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: Some(PathBuf::from(cwd)),
            ..Self::default()
        }
    }

    /// Points code highlighting at the light or dark palette.
    pub fn with_scheme(mut self, scheme: Scheme) -> Self {
        self.scheme = scheme;
        self
    }

    /// The palette this context renders with, for diff tinting.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The working directory local paths resolve against, if any.
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }
}

/// Appends the rendered form of `source` to `container`.
pub fn render_into(container: &gtk::Box, source: &str, ctx: &Ctx) {
    append_blocks(container, &parse_nodes(source), ctx);
}

/// GFM markdown as block nodes; unparseable input falls back to one
/// paragraph of the raw text. Pure, so it is testable without GTK.
fn parse_nodes(source: &str) -> Vec<Node> {
    let options = markdown::Options::gfm();
    markdown::to_mdast(source, &options.parse)
        .ok()
        .and_then(|tree| tree.children().cloned())
        .unwrap_or_else(|| {
            vec![Node::Paragraph(markdown::mdast::Paragraph {
                children: vec![Node::Text(markdown::mdast::Text {
                    value: source.to_string(),
                    position: None,
                })],
                position: None,
            })]
        })
}

/// One block's widgets. Paragraphs that mix images with text split into
/// runs so each image gets its own widget between prose labels.
fn append_node(container: &gtk::Box, node: &Node, ctx: &Ctx) {
    if let Node::Paragraph(p) = node
        && p.children.iter().any(|n| matches!(n, Node::Image(_)))
    {
        append_mixed_paragraph(container, &p.children, ctx);
        return;
    }
    if let Some(widget) = block(node, ctx) {
        container.append(&widget);
    }
}

/// A paragraph with images: prose runs become labels, images become
/// pictures (or placeholders), in source order.
fn append_mixed_paragraph(container: &gtk::Box, children: &[Node], ctx: &Ctx) {
    let mut prose: Vec<&Node> = Vec::new();
    let flush = |prose: &mut Vec<&Node>| {
        if !prose.is_empty() {
            let markup: String = prose.iter().map(|n| inline(n, ctx)).collect();
            container.append(&paragraph(&markup));
            prose.clear();
        }
    };
    for child in children {
        if let Node::Image(i) = child {
            flush(&mut prose);
            container.append(&image_widget(i, ctx));
        } else {
            prose.push(child);
        }
    }
    flush(&mut prose);
}

fn block(node: &Node, ctx: &Ctx) -> Option<gtk::Widget> {
    match node {
        Node::Blockquote(q) => Some(blockquote(q, ctx).upcast()),
        Node::List(list) => Some(self::list(list, ctx).upcast()),
        Node::Table(table) => Some(table_widget(table, ctx).upcast()),
        _ => leaf_block(node, ctx),
    }
}

/// Code blocks and rules; prose falls through to `text_block`.
fn leaf_block(node: &Node, ctx: &Ctx) -> Option<gtk::Widget> {
    match node {
        Node::Code(code) => Some(code_block(&code.value, code.lang.as_deref(), ctx)),
        Node::ThematicBreak(_) => Some(gtk::Separator::new(gtk::Orientation::Horizontal).upcast()),
        _ => text_block(node, ctx),
    }
}

fn text_block(node: &Node, ctx: &Ctx) -> Option<gtk::Widget> {
    match node {
        Node::Paragraph(p) => Some(paragraph(&inline_children(&p.children, ctx)).upcast()),
        Node::Heading(h) => Some(heading(h, ctx).upcast()),
        _ => None,
    }
}

/// A heading as a `title-N` label; depths beyond 4 clamp to `title-4`.
fn heading(h: &markdown::mdast::Heading, ctx: &Ctx) -> gtk::Label {
    let label = prose_label(&inline_children(&h.children, ctx));
    label.add_css_class(&format!("title-{}", h.depth.clamp(1, 4)));
    label
}

/// Nested blocks stacked inside an accent-ruled quote box.
fn blockquote(q: &markdown::mdast::Blockquote, ctx: &Ctx) -> gtk::Box {
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
    append_blocks(&inner, &q.children, ctx);
    inner.add_css_class("md-quote");
    inner
}

/// Appends the rendered form of every child block we understand.
fn append_blocks(container: &gtk::Box, children: &[Node], ctx: &Ctx) {
    for child in children {
        append_node(container, child, ctx);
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
fn list(list: &markdown::mdast::List, ctx: &Ctx) -> gtk::Box {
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
        append_blocks(&body, &item.children, ctx);
        row.append(&body);
        inner.append(&row);
    }
    inner.add_css_class("md-list");
    inner
}

/// A selectable, wrapping paragraph with Pango markup.
fn paragraph(markup: &str) -> gtk::Label {
    let label = prose_label(markup);
    // The document font (libadwaita 1.8): larger size and line height
    // for the app's main content; a no-op on older runtimes.
    label.add_css_class("document");
    label
}

fn prose_label(markup: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .wrap(true)
        // WordChar breaks overlong tokens (paths, URLs) so they cannot
        // inflate the minimum width of the whole window.
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .selectable(true)
        // Focusable selectable labels auto-select all their text on focus,
        // so the first one in a freshly shown pane looks stray-highlighted.
        // Keep drag-to-copy, skip keyboard focus (same rule as the meta row).
        .can_focus(false)
        .build();
    connect_links(&label);
    label
}

/// /// Dispatch links: web → browser, hsv-file → file manager, else ignore.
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

fn reveal_in_file_manager(path: &Path, _window: Option<&gtk::Window>) {
    // // macOS lacks D-Bus session bus; use native `open` instead of portal.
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

/// A fenced code block: a language header with a copy button, then
/// monospace text on a framed, tinted background. Known languages get
/// syntect colors as Pango spans; the rest stays plain so the label's CSS
/// color applies.
fn code_block(code: &str, lang: Option<&str>, ctx: &Ctx) -> gtk::Widget {
    let label = gtk::Label::builder()
        .label(highlight::highlight(code, lang, ctx.scheme))
        .use_markup(true)
        .xalign(0.0)
        .selectable(true)
        // Same rule as prose: copyable, but never a focus target.
        .can_focus(false)
        .css_classes(["monospace", "md-code"])
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&label)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .css_classes(["md-code-frame", "card"])
        .build();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    outer.append(&code_header(lang, code));
    outer.append(&scroll);
    outer.upcast()
}

/// A code block's header: the language at left, a copy button at right
/// that copies the raw code and briefly confirms.
fn code_header(lang: Option<&str>, code: &str) -> gtk::Widget {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("code");
    row.append(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "dim-label", "monospace"])
            .build(),
    );
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy code")
        .css_classes(["flat"])
        .build();
    let text = code.to_string();
    copy.connect_clicked(move |btn| {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&text);
        }
        btn.set_icon_name("emblem-ok-symbolic");
        btn.set_tooltip_text(Some("Copied"));
        let btn2 = btn.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            btn2.set_icon_name("edit-copy-symbolic");
            btn2.set_tooltip_text(Some("Copy code"));
        });
    });
    row.append(&copy);
    row.upcast()
}

/// A GFM table as a grid of labels with a dim header row.
/// A GFM table as a grid of labels with a dim header row. Wide tables
/// scroll sideways instead of stretching the reader (and the window).
fn table_widget(table: &markdown::mdast::Table, ctx: &Ctx) -> gtk::Widget {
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
                .label(inline_children(&cell.children, ctx))
                .use_markup(true)
                .wrap(true)
                .xalign(0.0)
                .css_classes(classes)
                .build();
            connect_links(&cell_label);
            grid.attach(&cell_label, c as i32, r as i32, 1, 1);
        }
    }
    gtk::ScrolledWindow::builder()
        .child(&grid)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build()
        .upcast()
}

/// Inline nodes to Pango markup. Text is escaped; styling becomes tags.
fn inline_children(nodes: &[Node], ctx: &Ctx) -> String {
    nodes.iter().map(|node| inline(node, ctx)).collect()
}

fn inline(node: &Node, ctx: &Ctx) -> String {
    match node {
        Node::Text(t) => autolink(&t.value, ctx),
        Node::InlineCode(c) => format!("<tt>{}</tt>", code_span(&c.value, ctx)),
        Node::Strong(s) => format!("<b>{}</b>", inline_children(&s.children, ctx)),
        Node::Emphasis(e) => format!("<i>{}</i>", inline_children(&e.children, ctx)),
        Node::Delete(d) => format!("<s>{}</s>", inline_children(&d.children, ctx)),
        Node::Link(l) if is_web_url(&l.url) => format!(
            "<a href=\"{}\">{}</a>",
            escape(&l.url),
            link_children(&l.children, ctx)
        ),
        // Non-web schemes (file:, javascript:, …) render as plain text.
        Node::Link(l) => link_children(&l.children, ctx),
        Node::Break(_) => "\n".to_string(),
        // Images inside emphasis, links or table cells stay placeholders;
        // top-level ones become pictures via `append_mixed_paragraph`.
        Node::Image(i) => image_placeholder(&i.alt),
        // Footnotes, HTML and the rest fall back to their children or text.
        other => match other.children() {
            Some(children) => inline_children(children, ctx),
            None => String::new(),
        },
    }
}

/// Pango-escapes text for safe inclusion in markup labels.
pub(crate) fn escape(text: &str) -> String {
    gtk::glib::markup_escape_text(text).to_string()
}

/// A left-aligned, wrapping caption label for markup headers (file
/// names, line ranges) above code and diff cards.
pub(crate) fn caption_label(markup: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["caption"])
        .build()
}

/// The italic stand-in shown when an image cannot be displayed inline.
fn image_placeholder(alt: &str) -> String {
    format!("<i>[image: {}]</i>", escape(alt))
}

/// Largest embedded payload we decode; bigger ones stay placeholders so a
/// pathological log line cannot balloon memory or stall the reader.
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Longest edge of an inline image, in pixels; larger ones scale down.
const MAX_IMAGE_EDGE: i32 = 720;

/// One markdown image: local files and `data:` URLs render as pictures,
/// anything else (remote URLs, missing files) keeps the placeholder.
fn image_widget(image: &markdown::mdast::Image, ctx: &Ctx) -> gtk::Widget {
    let texture = image_texture(&image.url, ctx);
    picture_or_placeholder(texture, &image.alt)
}

/// An attached prompt image: decoded bytes become a picture; payloads we
/// cannot load keep a dim placeholder naming the MIME type.
pub fn attached_image_widget(image: &PromptImage) -> gtk::Widget {
    let texture = if !image.data.is_empty() && image.data.len() <= MAX_IMAGE_BYTES {
        texture_from_bytes(&image.data)
    } else {
        None
    };
    let alt = if image.mime_type.is_empty() {
        "attached image".to_string()
    } else {
        format!("attached image ({})", image.mime_type)
    };
    picture_or_placeholder(texture, &alt)
}

/// A texture as a shrink-to-fit picture, or the italic placeholder.
fn picture_or_placeholder(texture: Option<gtk::gdk::Texture>, alt: &str) -> gtk::Widget {
    match texture {
        Some(texture) => {
            let picture = gtk::Picture::builder()
                .paintable(&texture)
                .can_shrink(true)
                .content_fit(gtk::ContentFit::ScaleDown)
                .halign(gtk::Align::Start)
                .css_classes(["md-image"])
                .build();
            picture.set_size_request(
                texture.width().min(MAX_IMAGE_EDGE),
                texture.height().min(MAX_IMAGE_EDGE),
            );
            picture.upcast()
        }
        None => prose_label(&image_placeholder(alt)).upcast(),
    }
}

/// Loads the bytes behind a markdown image URL, when we can reach them.
fn image_texture(url: &str, ctx: &Ctx) -> Option<gtk::gdk::Texture> {
    if let Some(rest) = url.strip_prefix("data:") {
        let (header, data) = rest.split_once(',')?;
        if !header.ends_with(";base64") || !header.starts_with("image/") {
            return None;
        }
        let bytes = rappel::sessions::decode_image_data(data);
        return texture_from_bytes(&bytes);
    }
    if is_web_url(url) {
        // Remote images would need network fetches; keep the placeholder.
        return None;
    }
    let path = local_image_path(url, ctx)?;
    let file = gio::File::for_path(&path);
    let (bytes, _) = file.load_bytes(None::<&gio::Cancellable>).ok()?;
    texture_from_bytes(&bytes)
}

/// Resolves a markdown image path against the session cwd; only existing
/// regular files qualify. `file://` URLs are accepted too.
fn local_image_path(url: &str, ctx: &Ctx) -> Option<PathBuf> {
    let raw = url.strip_prefix("file://").unwrap_or(url);
    if raw.contains("://") {
        return None;
    }
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        ctx.cwd.as_ref()?.join(raw)
    };
    path.is_file().then_some(path)
}

/// Decodes encoded image bytes into a GPU texture; `None` when the
/// payload is empty, oversized or not a supported image format.
fn texture_from_bytes(bytes: &[u8]) -> Option<gtk::gdk::Texture> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    gtk::gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok()
}

/// /// Linkify code spans that are exactly one existing file path.
fn code_span(code: &str, ctx: &Ctx) -> String {
    if let Some(cwd) = &ctx.cwd {
        let token = code.trim();
        // `src/sessions.rs::events()` → check `src/sessions.rs` only.
        let path_part = token.split("::").next().unwrap_or(token);
        let mentions = file_paths::mentions(path_part, cwd);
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

/// /// Skip autolink inside link labels: GFM already nests links there.
fn link_children(nodes: &[Node], ctx: &Ctx) -> String {
    nodes
        .iter()
        .map(|node| match node {
            Node::Text(t) => escape(&t.value),
            other => inline(other, ctx),
        })
        .collect()
}

/// /// Autolink URLs and file paths in plain text only (not code spans/blocks).
pub fn autolink(text: &str, ctx: &Ctx) -> String {
    // // Merge URL and path spans left-to-right so neither swallows the other.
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
    if let Some(cwd) = &ctx.cwd {
        for m in file_paths::mentions(text, cwd) {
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
    fn para(source: &str, ctx: &Ctx) -> String {
        let tree = markdown::to_mdast(source, &markdown::Options::gfm().parse).unwrap();
        let Node::Root(root) = tree else {
            panic!("expected a root node")
        };
        let Node::Paragraph(p) = &root.children[0] else {
            panic!("expected a paragraph, got {:?}", root.children[0])
        };
        inline_children(&p.children, ctx)
    }

    /// A temp tree with `src/foo.rs`; its ctx resolves paths against it.
    struct SessionTree(TempDir);
    impl SessionTree {
        fn new() -> Self {
            let dir = TempDir::new();
            dir.write("src/foo.rs", "fn main() {}");
            Self(dir)
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
        /// Rendering context rooted at the fixture tree.
        fn ctx(&self) -> Ctx {
            Ctx::new(&self.path().to_string_lossy())
        }
        /// Escaped href for the fixture file, as it appears in links.
        fn foo_href(&self) -> String {
            escape(&self.path().join("src/foo.rs").to_string_lossy())
        }
    }

    #[test]
    fn inline_markup_escapes_and_styles() {
        // Arrange
        let source = "a < b **bold** `code` [link](https://x.y)";

        // Act
        let markup = para(source, &Ctx::default());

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
            let markup = para(source, &Ctx::default());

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
            let markup = autolink(text, &Ctx::default());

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
            let markup = autolink(text, &Ctx::default());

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
            let markup = autolink(text, &Ctx::default());

            // Assert
            assert_eq!(markup, text);
        }
    }

    #[test]
    fn code_spans_are_not_linkified() {
        // Arrange
        let source = "`https://x.y` and https://x.y";

        // Act
        let markup = para(source, &Ctx::default());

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
            let markup = para(&format!("`{code}`"), &tree.ctx());

            // Assert
            assert_eq!(
                markup,
                format!("<tt><a href=\"hsv-file:{href}\">{code}</a></tt>")
            );
        }

        // Act: missing paths and mixed content stay plain code.
        let missing = code_span("src/missing.rs", &tree.ctx());
        let mixed = code_span("cat src/foo.rs", &tree.ctx());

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
        let linked = autolink("fixed src/foo.rs:42 today", &tree.ctx());
        let missing = autolink("src/missing.rs stays plain", &tree.ctx());
        // URLs win over path-looking tails.
        let url_wins = autolink("https://x.y/src/foo.rs", &tree.ctx());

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
        let markup = autolink("see https://x.y/a and src/foo.rs done", &tree.ctx());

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
        let markup = para(source, &Ctx::default());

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

    /// A real 2×1 PNG, encoded at test time so fixtures stay valid.
    fn png_bytes() -> Vec<u8> {
        let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 2, 1)
            .expect("pixbuf");
        pixbuf
            .save_to_bufferv("png", &[])
            .expect("png encoding is available")
    }

    /// Every picture under `widget`, depth-first in child order.
    fn pictures(widget: &gtk::Widget) -> Vec<gtk::Picture> {
        let mut out = Vec::new();
        if let Ok(picture) = widget.clone().downcast::<gtk::Picture>() {
            out.push(picture);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            out.extend(pictures(&c));
            child = c.next_sibling();
        }
        out
    }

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

    fn grids(widget: &gtk::Widget) -> Vec<gtk::Grid> {
        let mut out = Vec::new();
        if let Ok(grid) = widget.clone().downcast::<gtk::Grid>() {
            out.push(grid);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            out.extend(grids(&c));
            child = c.next_sibling();
        }
        out
    }

    /// Every ScrolledWindow under `widget`, depth-first in child order.
    fn frames(widget: &gtk::Widget) -> Vec<gtk::ScrolledWindow> {
        let mut out = Vec::new();
        if let Ok(sw) = widget.clone().downcast::<gtk::ScrolledWindow>() {
            out.push(sw);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            out.extend(frames(&c));
            child = c.next_sibling();
        }
        out
    }

    /// Renders `source` into a fresh box and returns it.
    #[test]
    fn parse_nodes_returns_blocks_for_markdown() {
        // Act: heading plus paragraph parse into two blocks.
        let nodes = parse_nodes("# Title\n\nbody text");

        // Assert
        assert!(matches!(nodes[0], Node::Heading(_)));
        assert!(matches!(nodes[1], Node::Paragraph(_)));
    }

    fn rendered(source: &str) -> gtk::Box {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        render_into(&container, source, &Ctx::default());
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
            // Wide tables scroll sideways, so the grid lives inside a
            // ScrolledWindow (possibly via a viewport); walk the subtree.
            let table = kids.iter().flat_map(grids).next();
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
            // The table also scrolls, so pick the frame by its CSS class
            // rather than grabbing the first ScrolledWindow.
            let code = frames(&container.clone().upcast())
                .into_iter()
                .find(|sw| sw.has_css_class("md-code-frame"));
            check(code.is_some(), "code frame");
            let code = code.unwrap();
            check(code.has_css_class("md-code-frame"), "code frame css class");
            // GTK versions differ in how a ScrolledWindow wraps its child
            // (directly or through a viewport), so walk the whole subtree.
            let code_labels = labels(&code.clone().upcast());
            // Known languages render as color spans, so compare the
            // plain text, not the markup.
            check(
                code_labels.iter().any(|l| l.text() == "fn main() {}"),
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
            // Selectable labels must not be focus targets: GTK selects all
            // their text on focus, which reads as a stray highlight when a
            // pane is shown. Drag-to-copy still works without focus.
            for l in all.iter().filter(|l| l.is_selectable()) {
                check(
                    !l.can_focus(),
                    &format!("selectable label focusable: {:?}", l.label()),
                );
            }
        });
    }

    #[test]
    fn fenced_code_with_a_known_language_gets_color_spans() {
        with_gtk(move || {
            // Act: render with the dark palette chosen per render.
            let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
            render_into(
                &container,
                "```rust\nfn main() {}\n```\n",
                &Ctx::default().with_scheme(Scheme::Dark),
            );

            // Assert: the code label carries Pango color spans, and its
            // plain text still reads exactly like the fence body.
            let frame = frames(&container.clone().upcast())
                .into_iter()
                .find(|sw| sw.has_css_class("md-code-frame"))
                .expect("code frame");
            let label = labels(&frame.upcast())
                .into_iter()
                .find(|l| l.has_css_class("md-code"))
                .expect("code label");
            assert!(label.uses_markup());
            assert!(label.label().contains("<span foreground=\"#"));
            assert_eq!(label.text(), "fn main() {}");
        });
    }

    #[test]
    fn unlabelled_fences_stay_plain_text() {
        with_gtk(move || {
            // Act: no language token → no spans, CSS color applies.
            let container = rendered("```\nplain <text> & more\n```\n");

            // Assert
            let frame = frames(&container.clone().upcast())
                .into_iter()
                .find(|sw| sw.has_css_class("md-code-frame"))
                .expect("code frame");
            let label = labels(&frame.upcast())
                .into_iter()
                .find(|l| l.has_css_class("md-code"))
                .expect("code label");
            assert!(!label.label().contains("<span"));
            assert_eq!(label.text(), "plain <text> & more");
        });
    }

    #[test]
    fn code_block_has_a_language_header_and_copy_button() {
        with_gtk(move || {
            let container = rendered("```rust\nfn main() {}\n```\n");
            let all = labels(&container.clone().upcast());
            // The language shows in the header.
            assert!(all.iter().any(|l| l.label() == "rust"));
            // A copy button sits beside it.
            let buttons = descendants(&container.clone().upcast())
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Button>().ok())
                .collect::<Vec<_>>();
            assert!(
                buttons
                    .iter()
                    .any(|b| b.tooltip_text().as_deref() == Some("Copy code"))
            );
        });
    }

    /// Every widget under `root`, depth-first.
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

    #[test]
    fn markdown_images_render_inline_between_prose_runs() {
        with_gtk(move || {
            // Arrange: a local PNG referenced relatively against the cwd.
            let dir = TempDir::new();
            let png = png_bytes();
            std::fs::write(dir.path().join("pic.png"), &png).unwrap();
            let ctx = Ctx::new(&dir.path().to_string_lossy());
            let container = gtk::Box::new(gtk::Orientation::Vertical, 0);

            // Act
            render_into(&container, "before ![shot](pic.png) after", &ctx);

            // Assert: prose → picture → prose, in source order.
            let pics = pictures(&container.clone().upcast());
            assert_eq!(pics.len(), 1);
            assert!(pics[0].has_css_class("md-image"));
            let texts: Vec<String> = labels(&container.clone().upcast())
                .iter()
                .map(|l| l.label().to_string())
                .collect();
            assert_eq!(texts, ["before ", " after"]);
        });
    }

    #[test]
    fn data_url_images_render_and_remote_or_missing_stay_placeholders() {
        with_gtk(move || {
            // Arrange
            let b64 = glib::base64_encode(&png_bytes());
            let container = gtk::Box::new(gtk::Orientation::Vertical, 0);

            // Act: data URL renders; https and missing files keep placeholders.
            render_into(
                &container,
                &format!(
                    "![embedded](data:image/png;base64,{b64})\n\n\
                     ![remote](https://x.y/p.png)\n\n\
                     ![gone](missing.png)\n"
                ),
                &Ctx::default(),
            );

            // Assert
            assert_eq!(pictures(&container.clone().upcast()).len(), 1);
            let texts: Vec<String> = labels(&container.clone().upcast())
                .iter()
                .map(|l| l.label().to_string())
                .collect();
            assert!(texts.contains(&"<i>[image: remote]</i>".to_string()));
            assert!(texts.contains(&"<i>[image: gone]</i>".to_string()));
        });
    }

    #[test]
    fn attached_images_render_as_pictures_and_bad_payloads_as_placeholders() {
        with_gtk(move || {
            // Arrange
            let good = PromptImage {
                mime_type: "image/png".into(),
                data: png_bytes(),
            };
            let bad = PromptImage {
                mime_type: "image/png".into(),
                data: b"not an image".to_vec(),
            };
            let empty = PromptImage {
                mime_type: String::new(),
                data: Vec::new(),
            };

            // Act
            let shown = attached_image_widget(&good);
            let broken = attached_image_widget(&bad);
            let missing = attached_image_widget(&empty);

            // Assert
            assert!(shown.is::<gtk::Picture>());
            let broken_label = broken.downcast::<gtk::Label>().unwrap();
            assert_eq!(
                broken_label.label(),
                "<i>[image: attached image (image/png)]</i>"
            );
            let missing_label = missing.downcast::<gtk::Label>().unwrap();
            assert_eq!(missing_label.label(), "<i>[image: attached image]</i>");
        });
    }

    #[test]
    fn images_inside_lists_and_quotes_render_too() {
        with_gtk(move || {
            // Arrange
            let b64 = glib::base64_encode(&png_bytes());
            let source = format!(
                "> quoted ![q](data:image/png;base64,{b64})\n\n\
                 - item ![i](data:image/png;base64,{b64})\n"
            );

            // Act
            let container = rendered(&source);

            // Assert: one picture per nested image.
            assert_eq!(pictures(&container.upcast()).len(), 2);
        });
    }
}
