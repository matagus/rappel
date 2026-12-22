//! Syntax highlighting for fenced code blocks: syntect scopes become
//! Pango markup spans. Pure text in, markup out — no GTK widgets here,
//! so the mapping is testable without a display. Two bundled themes
//! (light/dark); the caller picks one per render and re-renders when
//! the desktop color scheme flips.

use std::sync::LazyLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// Which palette highlighted code uses; follows the desktop color scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

/// The bundled theme for a scheme: GitHub-like light, base16-ocean dark.
fn theme(scheme: Scheme) -> &'static Theme {
    let name = match scheme {
        Scheme::Light => "InspiredGitHub",
        Scheme::Dark => "base16-ocean.dark",
    };
    &THEMES.themes[name]
}

/// Looks up a fence's language token ("rust", "python", …). Unknown or
/// absent tokens fall back to plain text, never a guessed syntax.
fn syntax_for(lang: Option<&str>) -> &'static syntect::parsing::SyntaxReference {
    let Some(token) = lang.map(str::trim).filter(|t| !t.is_empty()) else {
        return SYNTAXES.find_syntax_plain_text();
    };
    SYNTAXES
        .find_syntax_by_token(&token.to_ascii_lowercase())
        .unwrap_or_else(|| SYNTAXES.find_syntax_plain_text())
}

/// `code` as Pango markup with a foreground span per syntect region.
/// Plain-text fallback (no/unknown language) returns escaped text only,
/// so unlabelled fences keep the label's own CSS color.
pub fn highlight(code: &str, lang: Option<&str>, scheme: Scheme) -> String {
    let syntax = syntax_for(lang);
    if syntax.name == "Plain Text" {
        return escape(code);
    }
    let theme = theme(scheme);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut out = String::new();
    for line in LinesWithEndings::from(code) {
        append_line(&mut out, line, &mut highlighter, theme);
    }
    out
}

/// Per-line highlighted markup without trailing newlines, carrying the
/// highlighter's state across lines so multi-line constructs stay correct.
/// Used by the reader to put a line-number gutter beside highlighted code.
pub fn highlight_lines(code: &str, lang: Option<&str>, scheme: Scheme) -> Vec<String> {
    let syntax = syntax_for(lang);
    if syntax.name == "Plain Text" {
        return code.lines().map(|l| escape(l).to_string()).collect();
    }
    let theme = theme(scheme);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut out = Vec::new();
    for line in LinesWithEndings::from(code) {
        let regions = highlighter
            .highlight_line(line, &SYNTAXES)
            .unwrap_or_else(|_| vec![(syntect::highlighting::Style::default(), line)]);
        let mut markup = String::new();
        for (style, text) in regions {
            let text = text.trim_end_matches(['\n', '\r']);
            if text.is_empty() {
                continue;
            }
            let color = visible_color(style.foreground, theme);
            markup.push_str(&format!(
                "<span foreground=\"{}\">{}</span>",
                hex(color),
                escape(text)
            ));
        }
        out.push(markup);
    }
    out
}

/// One line's regions as `<span foreground>` runs; parse failures keep
/// the line readable in the theme's default foreground.
fn append_line(out: &mut String, line: &str, highlighter: &mut HighlightLines, theme: &Theme) {
    let regions = highlighter
        .highlight_line(line, &SYNTAXES)
        .unwrap_or_else(|_| vec![(syntect::highlighting::Style::default(), line)]);
    for (style, text) in regions {
        let color = visible_color(style.foreground, theme);
        out.push_str(&format!(
            "<span foreground=\"{}\">{}</span>",
            hex(color),
            escape(text)
        ));
    }
}

/// Theme foregrounds can be near-invisible on our tinted frame (e.g.
/// white comments in a light theme); fall back to the theme's own
/// default foreground when a region color matches the background too
/// closely. Keeps every span legible in both schemes.
fn visible_color(foreground: Color, theme: &Theme) -> Color {
    let bg = theme.settings.background.unwrap_or(Color::WHITE);
    if close(foreground, bg) {
        theme.settings.foreground.unwrap_or(foreground)
    } else {
        foreground
    }
}

/// Whether two colors are perceptually near-identical (per channel).
fn close(a: Color, b: Color) -> bool {
    const TOLERANCE: u8 = 24;
    a.r.abs_diff(b.r) <= TOLERANCE
        && a.g.abs_diff(b.g) <= TOLERANCE
        && a.b.abs_diff(b.b) <= TOLERANCE
}

fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Pango-escapes text (same rule as the markdown renderer).
fn escape(text: &str) -> String {
    gtk4::glib::markup_escape_text(text).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_missing_languages_stay_plain() {
        // Arrange
        let code = "fn main() {}";

        // Act
        let none = highlight(code, None, Scheme::Light);
        let unknown = highlight(code, Some("not-a-language"), Scheme::Dark);
        let empty = highlight(code, Some("  "), Scheme::Light);

        // Assert: escaped text, no color spans.
        for markup in [none, unknown, empty] {
            assert_eq!(markup, "fn main() {}");
        }
    }

    #[test]
    fn rust_keywords_get_colored_spans_in_both_schemes() {
        // Arrange
        let code = "fn main() {}\n";

        // Act
        let light = highlight(code, Some("rust"), Scheme::Light);
        let dark = highlight(code, Some("rust"), Scheme::Dark);

        // Assert: spans exist, differ by scheme, and keep the text intact.
        assert!(light.contains("<span foreground=\"#"));
        assert!(dark.contains("<span foreground=\"#"));
        assert_ne!(light, dark);
        assert_eq!(strip_spans(&light), code);
        assert_eq!(strip_spans(&dark), code);
    }

    #[test]
    fn highlight_lines_splits_per_line_without_newlines() {
        // Arrange
        let code = "fn main() {}\nlet x = 1;";

        // Act
        let lines = highlight_lines(code, Some("rust"), Scheme::Light);

        // Assert: one entry per line, no embedded newlines, text intact.
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| !l.contains('\n')));
        assert!(lines.iter().all(|l| l.contains("<span foreground=\"#")));
        let plain: Vec<String> = lines.iter().map(|l| strip_spans(l)).collect();
        assert_eq!(plain.join("\n"), code);
    }

    #[test]
    fn highlight_lines_plain_fallback_matches_line_count() {
        let lines = highlight_lines("a\nb\nc", Some("not-a-language"), Scheme::Dark);
        assert_eq!(lines, vec!["a", "b", "c"]);
        assert!(highlight_lines("", None, Scheme::Light).is_empty());
    }

    #[test]
    fn language_tokens_are_case_insensitive_and_trimmed() {
        // Arrange & Act
        let upper = highlight("x = 1", Some("Python"), Scheme::Light);
        let lower = highlight("x = 1", Some(" python "), Scheme::Light);

        // Assert
        assert_eq!(upper, lower);
        assert!(upper.contains("<span"));
    }

    #[test]
    fn markup_special_characters_are_escaped_inside_spans() {
        // Arrange: Rust generics and strings exercise <, >, &, quotes.
        let code = "let x: Vec<u8> = vec![]; // a & b\n";

        // Act
        let markup = highlight(code, Some("rust"), Scheme::Dark);

        // Assert
        // Regions may split `<u8>` across spans, so check the characters.
        assert!(markup.contains("&lt;") && markup.contains("&gt;"));
        assert!(markup.contains("&amp;"));
        assert!(!markup.contains("<u8>"));
        assert_eq!(strip_spans(&markup), code);
    }

    #[test]
    fn multiline_state_carries_across_lines() {
        // Arrange: a block comment opened on line 1 must color line 2.
        let code = "/* start\nstill comment */\n";

        // Act
        let markup = highlight(code, Some("rust"), Scheme::Light);

        // Assert: both lines share the comment color.
        let first = markup.lines().next().unwrap_or_default();
        let second_line_start = markup.find("still comment").expect("second line present");
        let span_before = markup[..second_line_start]
            .rfind("<span foreground=\"")
            .expect("a span before line two");
        let color = &markup[span_before..second_line_start];
        assert!(first.contains(color.trim_end_matches("\">")), "{markup}");
    }

    #[test]
    fn empty_code_highlights_to_empty_markup() {
        assert_eq!(highlight("", Some("rust"), Scheme::Dark), "");
    }

    /// Removes span tags and unescapes entities, recovering the source.
    fn strip_spans(markup: &str) -> String {
        let mut out = String::new();
        let mut rest = markup;
        while let Some(start) = rest.find('<') {
            out.push_str(&rest[..start]);
            let end = rest[start..].find('>').expect("closed tag") + start;
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        out.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
    }
}
