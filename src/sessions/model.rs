//! Harness-agnostic session model: what the UI lists, searches and
//! renders, plus shared text helpers. Adapters (e.g. `pi`) fill these
//! types from each harness's on-disk format.

use std::path::PathBuf;

use super::Harness;

/// One session on disk, with just enough text to list and search it.
#[derive(Debug, Clone)]
pub struct Session {
    /// Which harness produced this session.
    pub harness: Harness,
    pub path: PathBuf,
    /// Working directory the session ran in.
    pub cwd: String,
    /// ISO timestamp from the session header (sorts chronologically).
    pub timestamp: String,
    /// First user message, trimmed to one line; the fallback title.
    pub title: String,
    /// Harness-assigned display name (Pi `/name`, Claude AI title), if any.
    /// Preferred over `title` wherever the session is named to the user.
    pub name: Option<String>,
    /// Lowercased user + assistant text, for substring search.
    pub(crate) haystack: String,
    /// /// Cached so view/filter switches never re-read the file.
    pub(crate) events: Vec<Event>,
    /// Models, counts, duration and token cost, for the reader header.
    pub(crate) meta: Metadata,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metadata {
    /// Distinct assistant models in first-seen order.
    pub models: Vec<String>,
    /// User prompts in the conversation.
    pub prompts: usize,
    /// Assistant replies (messages with content).
    pub replies: usize,
    /// Tool invocations.
    pub tool_calls: usize,
    /// Wall time from the header to the last timestamped entry, if known.
    pub duration_ms: Option<i64>,
    /// Token totals summed over assistant messages that logged usage.
    pub tokens: Option<Tokens>,
    /// Cost in USD summed over logged usage; `None` when nothing was logged.
    pub cost_usd: Option<f64>,
}

/// Token counters summed across a session's assistant messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    /// Every token category together — what "total tokens" means here.
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

impl Session {
    /// Whether every whitespace-separated needle occurs in the conversation.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.to_lowercase();
        q.split_whitespace()
            .all(|word| self.haystack.contains(word))
    }
}

/// One image attached to a prompt. Harnesses embed the bytes as base64;
/// adapters decode them at parse time so the UI only sees raw bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptImage {
    /// MIME type as logged (`image/png`…); empty when unknown.
    pub mime_type: String,
    /// Decoded image bytes; empty when the payload was missing or invalid.
    pub data: Vec<u8>,
}

impl PromptImage {
    /// Whether the bytes can be handed to an image loader.
    pub fn is_renderable(&self) -> bool {
        !self.data.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A user prompt: text plus the images attached to it.
    Prompt {
        text: String,
        images: Vec<PromptImage>,
    },
    /// Assistant reasoning ("thinking" block).
    Thinking {
        text: String,
    },
    Text {
        text: String,
        final_answer: bool,
    },
    /// A tool invocation; its result arrives as a later `ToolResult`.
    Call(ToolCall),
    /// The outcome of an earlier call, matched by id when possible.
    ToolResult {
        call_id: String,
        output: String,
        is_error: bool,
        timestamp: i64,
    },
}
/// A tool invocation with the bits worth a one-line preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// First meaningful argument (command, path, pattern…), squeezed.
    pub key_arg: String,
    /// All arguments, pretty-printed, for the expanded view.
    pub args_json: String,
    pub timestamp: i64,
}
impl Session {
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// The compact metadata row's data, computed once at load.
    pub fn metadata(&self) -> &Metadata {
        &self.meta
    }

    /// The title to show the user: the harness-assigned name when present,
    /// otherwise the first user prompt.
    pub fn display_title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.title)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub cwd: String,
    pub count: usize,
    /// Timestamp of the most recent session (ISO, sorts chronologically).
    pub last_timestamp: String,
}

/// /// Newest first; ties break on path for stable ordering.
pub fn project_summaries<'a>(
    sessions: impl IntoIterator<Item = &'a Session>,
) -> Vec<ProjectSummary> {
    let mut by_cwd: std::collections::BTreeMap<&str, ProjectSummary> =
        std::collections::BTreeMap::new();
    for s in sessions {
        let entry = by_cwd.entry(s.cwd.as_str()).or_insert(ProjectSummary {
            cwd: s.cwd.clone(),
            count: 0,
            last_timestamp: String::new(),
        });
        entry.count += 1;
        if s.timestamp > entry.last_timestamp {
            entry.last_timestamp = s.timestamp.clone();
        }
    }
    let mut summaries: Vec<ProjectSummary> = by_cwd.into_values().collect();
    summaries.sort_by(|a, b| {
        b.last_timestamp
            .cmp(&a.last_timestamp)
            .then_with(|| a.cwd.cmp(&b.cwd))
    });
    summaries
}

/// /// Replace HOME prefix with ~; whole-component match only.
pub fn tilde_path(path: &str) -> String {
    let Some(home) = std::env::var_os("HOME") else {
        return path.to_string();
    };
    let home = home.to_string_lossy();
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return path.to_string();
    }
    if path == home {
        return "~".to_string();
    }
    match path.strip_prefix(home).filter(|rest| rest.starts_with('/')) {
        Some(rest) => format!("~{rest}"),
        None => path.to_string(),
    }
}

fn is_path_token(token: &str) -> bool {
    token.starts_with('/')
        || token.starts_with("~/")
        || token.starts_with("./")
        || token.starts_with("../")
}

/// /// Handle escaped/quoted spaces so they don't split into bogus tokens.
fn escaped_path_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let quote = match bytes.first() {
        Some(b'\'' | b'"') => Some(bytes[0]),
        _ => None,
    };
    let mut i = usize::from(quote.is_some());
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2, // escaped char (e.g. `\ `)
            b if Some(b) == quote => return i + 1,
            b' ' | b'\t' | b'\n' | b'\r' if quote.is_none() => return i,
            _ => i += 1,
        }
    }
    i
}

/// /// Strip leading paths (dragged screenshots); keep bare path over "(empty)".
fn strip_leading_paths(text: &str) -> &str {
    let trimmed = text.trim_start();
    let mut rest = trimmed;
    loop {
        let candidate = rest.trim_start_matches(['\'', '"']);
        if !is_path_token(candidate) {
            break;
        }
        let len = escaped_path_len(rest);
        rest = rest[len..].trim_start();
    }
    if rest.is_empty() { trimmed } else { rest }
}

pub fn first_line(text: &str) -> String {
    squeeze_line(strip_leading_paths(text))
}

/// First non-empty line, squeezed to at most 90 characters, text as-is.
pub fn squeeze_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(empty)");
    let mut chars = line.chars();
    let mut out: String = chars.by_ref().take(90).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::pi;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    /// Loads a one-prompt Pi session fixture, for summary tests.
    fn load_lines(dir: &TempDir, name: &str, lines: &str) -> Session {
        let path = dir.write(name, lines);
        pi::load(&path).unwrap()
    }

    /// A one-prompt session body: header plus a "hi" user message.
    fn session(ts: &str, cwd: &str) -> String {
        format!(
            "{}{}",
            crate::test_util::header(ts, cwd),
            crate::test_util::msg("user", "hi")
        )
    }

    #[test]
    fn title_skips_leading_file_paths() {
        // Arrange: (input, expected title) pairs.
        let cases = [
            // Unescaped path with spaces: only the leading `/…` token is dropped.
            (
                "/Users/me/Desktop/Screenshot 2026-12-10 at 8.40.29 AM.png take a look at this",
                "2026-12-10 at 8.40.29 AM.png take a look at this",
            ),
            // Shell-escaped path with spaces, then the real prompt.
            (
                r"/Users/me/Desktop/Screenshot\ 2026-12-10\ at\ 8.40.29\ AM.png why is this broken?",
                "why is this broken?",
            ),
            // Quoted path with spaces.
            (
                "\"/Users/me/Desktop/Screenshot 2026.png\" why is this broken?",
                "why is this broken?",
            ),
            ("~/notes.md ./a.rs summarize these", "summarize these"),
            // Path on its own line: fall through to the next line.
            (
                "/tmp/data.csv\nwhat does this contain?",
                "what does this contain?",
            ),
            // Nothing but a path: keep it rather than showing "(empty)".
            ("/tmp/data.csv", "/tmp/data.csv"),
            // Ordinary prompts are untouched, even ones mentioning paths later.
            ("Fix the bug in /tmp/x.rs", "Fix the bug in /tmp/x.rs"),
            ("Fix the bug", "Fix the bug"),
        ];

        for (text, expected) in cases {
            // Act
            let title = first_line(text);

            // Assert
            assert_eq!(title, expected, "{text}");
        }
    }

    #[test]
    fn squeeze_line_takes_first_non_empty_line_and_caps_at_90_chars() {
        // Arrange: (input, expected line) pairs.
        let cases = [
            ("", "(empty)"),
            ("\n \n\t\n", "(empty)"),
            ("\n  first real line  \nsecond", "first real line"),
            ("x\ny", "x"),
        ];

        for (text, expected) in cases {
            // Act
            let line = squeeze_line(text);

            // Assert
            assert_eq!(line, expected, "{text:?}");
        }

        // Arrange: multi-byte chars count as chars, not bytes.
        let long = "é".repeat(120);
        let exact = "a".repeat(90);

        // Act
        let squeezed = squeeze_line(&long);
        let untouched = squeeze_line(&exact);

        // Assert
        assert_eq!(squeezed, format!("{}…", "é".repeat(90)));
        assert_eq!(untouched, exact); // no ellipsis at exactly 90
    }

    #[test]
    fn display_title_prefers_the_name_over_the_first_prompt() {
        // Arrange: a named session and an unnamed one.
        let dir = TempDir::new();
        let named = load_lines(
            &dir,
            "named.jsonl",
            &format!(
                "{}{}{}",
                crate::test_util::header("t", "/tmp"),
                crate::test_util::msg("user", "hi"),
                "{\"type\":\"session_info\",\"name\":\"My session\"}\n",
            ),
        );
        let plain = load_lines(&dir, "plain.jsonl", &session("t", "/tmp"));

        // Act & Assert: the name wins when present; the prompt is the fallback.
        assert_eq!(named.display_title(), "My session");
        assert_eq!(named.title, "hi");
        assert_eq!(plain.name, None);
        assert_eq!(plain.display_title(), plain.title);
    }

    #[test]
    fn project_summaries_count_sessions_newest_first() {
        // Arrange: /old has one old session; /new has two, one newer.
        let dir = TempDir::new();
        let sessions: Vec<Session> = [
            ("2026-01-01T00:00:00Z", "/old"),
            ("2026-02-01T00:00:00Z", "/new"),
            ("2026-03-01T00:00:00Z", "/new"),
        ]
        .iter()
        .enumerate()
        .map(|(i, (ts, cwd))| load_lines(&dir, &format!("s{i}.jsonl"), &session(ts, cwd)))
        .collect();

        // Act
        let summaries = project_summaries(&sessions);

        // Assert: newest activity first, counts and last timestamps right.
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].cwd, "/new");
        assert_eq!(summaries[0].count, 2);
        assert_eq!(summaries[0].last_timestamp, "2026-03-01T00:00:00Z");
        assert_eq!(summaries[1].cwd, "/old");
        assert_eq!(summaries[1].count, 1);
        assert_eq!(summaries[1].last_timestamp, "2026-01-01T00:00:00Z");
    }

    #[test]
    fn project_summaries_break_ties_on_path_and_handle_empty() {
        // Arrange: equal timestamps, unsorted input.
        let dir = TempDir::new();
        let sessions: Vec<Session> = ["/z", "/a"]
            .iter()
            .enumerate()
            .map(|(i, cwd)| load_lines(&dir, &format!("s{i}.jsonl"), &session("t", cwd)))
            .collect();

        // Act
        let tied = project_summaries(&sessions);
        let none = project_summaries(&[]);

        // Assert: alphabetical tie-break, empty input yields nothing.
        assert_eq!(
            tied.iter().map(|p| p.cwd.as_str()).collect::<Vec<_>>(),
            ["/a", "/z"]
        );
        assert!(none.is_empty());
    }

    #[test]
    fn tilde_path_replaces_the_home_prefix() {
        // Arrange
        let _guard = env_guard();
        let _home = EnvVar::set("HOME", "/Users/me");

        // Act & Assert
        assert_eq!(
            tilde_path("/Users/me/Projects/repos/rust/app"),
            "~/Projects/repos/rust/app"
        );
        assert_eq!(tilde_path("/Users/me"), "~");
        assert_eq!(tilde_path("/tmp/elsewhere"), "/tmp/elsewhere");
    }

    #[test]
    fn tilde_path_only_matches_whole_components() {
        // Arrange
        let _guard = env_guard();
        let _home = EnvVar::set("HOME", "/Users/me/"); // trailing slash tolerated

        // Act & Assert: a sibling user is not inside home.
        assert_eq!(tilde_path("/Users/melody/app"), "/Users/melody/app");
        assert_eq!(tilde_path("/Users/me/app"), "~/app");
    }

    #[test]
    fn tilde_path_without_home_is_a_noop() {
        // Arrange
        let _guard = env_guard();
        let _home = EnvVar::unset("HOME");

        // Act & Assert
        assert_eq!(tilde_path("/Users/me/app"), "/Users/me/app");
    }

    #[test]
    fn tilde_path_with_an_empty_home_is_a_noop() {
        // Arrange: HOME set but empty (or just slashes) is no home at all.
        let _guard = env_guard();
        let _home = EnvVar::set("HOME", "");

        // Act & Assert
        assert_eq!(tilde_path("/Users/me/app"), "/Users/me/app");
    }
}
