//! Detecting local file paths in prose and tool output, resolving them
//! against the session's cwd. Only paths that exist on disk are linkified;
//! `:line[:col]` suffixes are stripped before checking existence.

use std::path::{Path, PathBuf};

/// A path mention found in text: its byte span (suffix included) and the
/// existing file it resolves to, without any `:line[:col]` suffix.
#[derive(Debug, PartialEq, Eq)]
pub struct FileMention {
    pub start: usize,
    pub end: usize,
    pub resolved: PathBuf,
}

/// Scans `text` for absolute (`/…`), home-relative (`~/…`) and cwd-relative
/// (`src/foo.rs:42`) paths that exist on disk. Mentions glued to a word or
/// embedded in a URL stay plain text.
pub fn mentions(text: &str, cwd: &Path) -> Vec<FileMention> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !starts_candidate(bytes, i) {
            i += 1;
            continue;
        }
        // Skip matches glued to a word ("xhttps://", "a/src") or inside a
        // URL ("https://x.y/a"): only whitespace and opening brackets count
        // as boundaries.
        let boundary = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`'));
        let raw_end = token_end(text, i);
        if boundary && raw_end > i {
            let raw = &text[i..raw_end];
            if !raw.contains("://")
                && let Some((path_part, end)) = strip_suffix(raw)
                && let Some(resolved) = resolve(path_part, cwd)
                && resolved.exists()
            {
                out.push(FileMention {
                    start: i,
                    end: i + end,
                    resolved,
                });
                i += end;
                continue;
            }
        }
        i = raw_end.max(i + 1);
    }
    out
}

/// Whether a path-looking token may start at byte `i`.
fn starts_candidate(bytes: &[u8], i: usize) -> bool {
    match bytes[i] {
        b'/' => true,
        b'~' => bytes.get(i + 1) == Some(&b'/'),
        // Relative paths start with a path character and need a slash
        // within the first 32 bytes, so bare words never get resolved;
        // the boundary check in `mentions` rejects mid-word starts like
        // "xsrc/foo".
        c if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-') => {
            bytes[i..(i + 32).min(bytes.len())].contains(&b'/')
        }
        _ => false,
    }
}

/// End of the token at `start`: stops at whitespace and opening brackets.
fn token_end(text: &str, start: usize) -> usize {
    let rest = &text[start..];
    rest.find(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`'))
        .map(|p| start + p)
        .unwrap_or(text.len())
}

/// Trims trailing sentence punctuation and unmatched closing brackets
/// that likely belong to the surrounding prose, not the token itself.
pub fn trim_trailing_punctuation(token: &str) -> &str {
    let mut token = token;
    while let Some(stripped) = token.strip_suffix(['.', ',', ';', ':', '!', '?']) {
        token = stripped;
    }
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        while token.ends_with(close) && token.matches(close).count() > token.matches(open).count() {
            token = &token[..token.len() - 1];
        }
    }
    token
}

/// Trims trailing prose punctuation, then strips a `:line[:col]` suffix.
/// Returns the path part and the byte length of the mention including
/// its suffix.
fn strip_suffix(raw: &str) -> Option<(&str, usize)> {
    let token = trim_trailing_punctuation(raw);
    if token.is_empty() {
        return None;
    }
    let path_part = strip_line_col(token);
    if path_part.is_empty() {
        return None;
    }
    Some((path_part, token.len()))
}

/// `src/foo.rs:42:7` → `src/foo.rs`; only all-digit suffixes are stripped.
fn strip_line_col(token: &str) -> &str {
    let mut path = token;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                path = head;
            }
            _ => break,
        }
    }
    path
}

/// Resolves a mention against the session cwd: absolute stays, `~/` uses
/// `$HOME`, anything else joins the cwd. `..` segments are allowed.
fn resolve(path: &str, cwd: &Path) -> Option<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(rest))
    } else if path.starts_with('/') {
        Some(PathBuf::from(path))
    } else {
        Some(cwd.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    /// A temp tree containing `src/foo.rs`; cleaned up on drop.
    fn fixture() -> TempDir {
        let dir = TempDir::new();
        dir.write("src/foo.rs", "fn main() {}");
        dir
    }

    #[test]
    fn relative_paths_resolve_against_the_session_cwd() {
        // Arrange
        let dir = fixture();
        let text = "see src/foo.rs:42:7 now";

        // Act
        let found = mentions(text, dir.path());
        // The app cwd is irrelevant: another cwd finds nothing.
        let other_cwd = mentions("see src/foo.rs now", Path::new("/nonexistent-hsv"));

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(&text[found[0].start..found[0].end], "src/foo.rs:42:7");
        assert_eq!(found[0].resolved, dir.path().join("src/foo.rs"));
        assert!(other_cwd.is_empty());
    }

    #[test]
    fn absolute_paths_and_missing_paths() {
        // Arrange
        let dir = fixture();
        let abs = format!("edit {}", dir.path().join("src/foo.rs").display());

        // Act
        let found = mentions(&abs, Path::new("/nonexistent-hsv"));
        let missing = mentions("src/missing.rs and /no/such/file", dir.path());

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].resolved, dir.path().join("src/foo.rs"));
        assert!(missing.is_empty());
    }

    #[test]
    fn line_and_col_suffixes_are_stripped_only_when_numeric() {
        // Arrange: (token, expected path part) pairs.
        let cases = [
            ("src/foo.rs:42", "src/foo.rs"),
            ("src/foo.rs:42:7", "src/foo.rs"),
            ("src/foo.rs:42:x", "src/foo.rs:42:x"),
            ("src/foo.rs:", "src/foo.rs:"),
            ("src/foo.rs", "src/foo.rs"),
        ];

        for (token, expected) in cases {
            // Act
            let path = strip_line_col(token);

            // Assert
            assert_eq!(path, expected, "{token}");
        }
    }

    #[test]
    fn sentence_punctuation_is_trimmed_from_mentions() {
        // Arrange
        let dir = fixture();
        let texts = [
            "open src/foo.rs.",
            "(src/foo.rs)",
            "open src/foo.rs,",
            "[src/foo.rs]",
            "{src/foo.rs}",
            "src/foo.rs!?;",
            "`src/foo.rs`",
            "\"src/foo.rs\"",
        ];

        for text in texts {
            // Act
            let found = mentions(text, dir.path());

            // Assert
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!(found[0].resolved, dir.path().join("src/foo.rs"), "{text}");
        }
    }

    #[test]
    fn punctuation_only_tokens_are_not_mentions() {
        // Arrange: "." starts a candidate but trims to nothing; ":42:7"
        // loses its whole token to the two-step numeric-suffix strip.
        let dir = fixture();

        // Act
        let found = mentions(". :42:7", dir.path());
        let dots = strip_suffix("...");
        let digits = strip_suffix(":42:7");
        let real = strip_suffix("a.rs:7");

        // Assert
        assert!(found.is_empty());
        assert_eq!(dots, None);
        assert_eq!(digits, None);
        assert_eq!(real, Some(("a.rs", 6)));
    }

    #[test]
    fn trailing_punctuation_trims_only_unmatched_closers() {
        // Arrange: (raw token, expected trim) pairs.
        let cases = [
            ("a/b.rs.,;:!??", "a/b.rs"),
            ("f(x)", "f(x)"),   // balanced parens stay
            ("f(x))", "f(x)"),  // unmatched closer goes
            ("a[b]}}", "a[b]"), // mixed bracket kinds
            ("...", ""),        // punctuation-only tokens vanish
            ("plain", "plain"),
        ];

        for (raw, trimmed) in cases {
            // Act
            let result = trim_trailing_punctuation(raw);

            // Assert
            assert_eq!(result, trimmed, "{raw}");
        }
    }

    #[test]
    fn urls_and_glued_words_are_not_paths() {
        // Arrange
        let dir = fixture();
        let texts = [
            "https://x.y/src/foo.rs",
            "xsrc/foo.rs",
            "no paths here",
            "~not-home/x",
            "word-with/slash-but-missing.rs",
        ];

        for text in texts {
            // Act
            let found = mentions(text, dir.path());

            // Assert
            assert!(found.is_empty(), "{text}");
        }
    }

    #[test]
    fn multiple_mentions_keep_their_spans_in_order() {
        // Arrange
        let dir = fixture();
        dir.write("src/bar.rs", "");
        let text = "src/foo.rs then src/bar.rs:3 and src/foo.rs again";

        // Act
        let found = mentions(text, dir.path());

        // Assert
        assert_eq!(found.len(), 3);
        let spans: Vec<&str> = found.iter().map(|m| &text[m.start..m.end]).collect();
        assert_eq!(spans, ["src/foo.rs", "src/bar.rs:3", "src/foo.rs"]);
        assert!(found.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn home_relative_paths_use_home() {
        // Arrange
        let dir = fixture();
        let _lock = env_guard();
        let _home = EnvVar::set("HOME", dir.path());

        // Act
        let found = mentions("config in ~/src/foo.rs now", Path::new("/nonexistent-hsv"));

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].resolved, dir.path().join("src/foo.rs"));
    }

    #[test]
    fn home_relative_paths_need_home_to_be_set() {
        // Arrange
        let dir = fixture();
        let _lock = env_guard();
        let _home = EnvVar::unset("HOME");

        // Act
        let found = mentions("~/src/foo.rs", dir.path());

        // Assert
        assert!(found.is_empty());
    }
}
