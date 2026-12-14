//! Pi session store (JSONL under `~/.pi/agent/sessions/`): scan, parse,
//! search. Only user/assistant messages matter; within a turn only the
//! final assistant text is kept as the answer, but search covers both
//! sides.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::jsonl::{
    self, AsText, Content, FromText, MetaBuilder, Usage, key_argument, mark_final_answers,
    prompt_image, text_of,
};
use super::model::{Event, Session, ToolCall, first_line};
use super::{Harness, SessionStore};

/// Where the Pi Coding Agent keeps its sessions.
fn sessions_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR") {
        return Some(PathBuf::from(dir).join("sessions"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi/agent/sessions"))
}

/// The Pi harness: JSONL files, one folder per project.
pub struct PiStore;

impl PiStore {
    /// Scans an explicit root instead of the configured one (tests).
    pub fn scan_at(&self, root: &Path) -> Vec<Session> {
        scan(root)
    }
}

impl SessionStore for PiStore {
    fn harness(&self) -> Harness {
        Harness::Pi
    }

    fn scan(&self) -> Vec<Session> {
        sessions_dir().map(|dir| scan(&dir)).unwrap_or_default()
    }

    fn delete(&self, session: &Session) -> std::io::Result<()> {
        delete(session)
    }
}

/// Appends the events one message contributes, if any.
fn push_message_events(events: &mut Vec<Event>, message: &Message) {
    match message.role {
        Role::User => {
            let images = message
                .blocks()
                .iter()
                .filter_map(|b| match b {
                    Block::Image { data, mime_type } => Some(prompt_image(mime_type, data)),
                    _ => None,
                })
                .collect();
            events.push(Event::Prompt {
                text: message.text(),
                images,
            });
        }
        Role::Assistant => {
            for block in message.blocks() {
                match block {
                    Block::Text { text } if !text.trim().is_empty() => {
                        events.push(Event::Text {
                            text: text.clone(),
                            final_answer: false,
                        });
                    }
                    Block::Thinking { thinking } => events.push(Event::Thinking {
                        text: thinking.clone(),
                    }),
                    Block::ToolCall {
                        id,
                        name,
                        arguments,
                    } => events.push(Event::Call(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        key_arg: key_argument(arguments),
                        args_json: serde_json::to_string_pretty(arguments).unwrap_or_default(),
                        timestamp: message.timestamp,
                    })),
                    _ => {}
                }
            }
        }
        Role::ToolResult => events.push(Event::ToolResult {
            call_id: message.tool_call_id.clone(),
            output: message.text(),
            is_error: message.is_error,
            timestamp: message.timestamp,
        }),
        Role::Other => {}
    }
}

/// The entries we care about; anything else deserializes to `Other`.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Entry {
    #[serde(rename = "session")]
    Header {
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        timestamp: String,
    },
    #[serde(rename = "message")]
    Message { message: Message },
    /// User-defined display name, set via `/name`, `--name` or an extension.
    #[serde(rename = "session_info")]
    SessionInfo {
        #[serde(default)]
        name: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct Message {
    role: Role,
    #[serde(default)]
    content: Content<Block>,
    #[serde(default)]
    timestamp: i64,
    #[serde(default, rename = "toolCallId")]
    tool_call_id: String,
    #[serde(default, rename = "isError")]
    is_error: bool,
    /// Assistant messages log which model produced them.
    #[serde(default)]
    model: String,
    /// Token usage, when the harness logged it.
    #[serde(default)]
    usage: Option<Usage>,
}

/// The message roles Pi logs; anything else contributes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Role {
    User,
    Assistant,
    ToolResult,
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking { thinking: String },
    #[serde(rename = "toolCall")]
    ToolCall {
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        arguments: serde_json::Value,
    },
    #[serde(rename = "image")]
    Image {
        /// Base64-encoded image bytes.
        #[serde(default)]
        data: String,
        #[serde(default, rename = "mimeType")]
        mime_type: String,
    },
    #[serde(other)]
    Other,
}

impl FromText for Block {
    fn from_text(text: String) -> Self {
        Block::Text { text }
    }
}

impl AsText for Block {
    fn as_text(&self) -> Option<&str> {
        match self {
            Block::Text { text } => Some(text),
            _ => None,
        }
    }
}

impl Message {
    /// The content blocks; absent content behaves like an empty list.
    fn blocks(&self) -> &[Block] {
        self.content.blocks()
    }

    /// All text blocks joined; thinking and tool calls stay out.
    fn text(&self) -> String {
        text_of(self.blocks())
    }
}

fn parse_line(line: &str) -> Option<Entry> {
    serde_json::from_str(line).ok()
}

/// Folds one entry into the running metadata.
fn observe(mb: &mut MetaBuilder, entry: &Entry) {
    match entry {
        Entry::Header { timestamp, .. } => mb.note_iso(timestamp),
        Entry::Message { message } => observe_message(mb, message),
        Entry::SessionInfo { .. } | Entry::Other => {}
    }
}

fn observe_message(mb: &mut MetaBuilder, message: &Message) {
    mb.note_ms(message.timestamp);
    match message.role {
        Role::User => mb.meta.prompts += 1,
        Role::Assistant => {
            if !message.blocks().is_empty() {
                mb.meta.replies += 1;
            }
            if !message.model.is_empty() && !mb.meta.models.contains(&message.model) {
                mb.meta.models.push(message.model.clone());
            }
            mb.meta.tool_calls += message
                .blocks()
                .iter()
                .filter(|b| matches!(b, Block::ToolCall { .. }))
                .count();
            if let Some(usage) = &message.usage {
                mb.add_usage(usage);
            }
        }
        Role::ToolResult | Role::Other => {}
    }
}

/// Captures the latest non-blank session name and makes it searchable.
/// Folded over every entry so `load` carries no name-handling branches.
fn note_name(name: &mut Option<String>, haystack: &mut String, entry: &Entry) {
    if let Entry::SessionInfo { name: n } = entry {
        let n = n.trim();
        if !n.is_empty() {
            *name = Some(n.to_string());
            haystack.push_str(&n.to_lowercase());
            haystack.push('\n');
        }
    }
}

pub fn load(path: &Path) -> Option<Session> {
    let file = fs::File::open(path).ok()?;
    let mut cwd = String::new();
    let mut timestamp = String::new();
    let mut title = String::new();
    let mut name: Option<String> = None;
    let mut haystack = String::new();
    let mut events = Vec::new();
    let mut meta = MetaBuilder::default();
    for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
        let Ok(line) = line else { break };
        let entry = parse_line(&line)?;
        observe(&mut meta, &entry);
        note_name(&mut name, &mut haystack, &entry);
        match entry {
            Entry::Header {
                cwd: c,
                timestamp: t,
            } => {
                cwd = c;
                timestamp = t;
            }
            Entry::Message { message } => {
                push_message_events(&mut events, &message);
                if !matches!(message.role, Role::User | Role::Assistant) {
                    continue;
                }
                let text = message.text();
                if message.role == Role::User && title.is_empty() {
                    title = first_line(&text);
                }
                haystack.push_str(&text.to_lowercase());
                haystack.push('\n');
            }
            Entry::SessionInfo { .. } | Entry::Other => {}
        }
    }
    mark_final_answers(&mut events);
    if timestamp.is_empty() || title.is_empty() {
        return None;
    }
    Some(Session {
        harness: Harness::Pi,
        path: path.to_path_buf(),
        cwd,
        timestamp,
        title,
        name,
        haystack,
        events,
        meta: meta.finish(),
    })
}

/// Scans every project folder under `root`, newest sessions first.
pub fn scan(root: &Path) -> Vec<Session> {
    jsonl::scan(root, load)
}

pub fn delete(session: &Session) -> std::io::Result<()> {
    fs::remove_file(&session.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_helpers::{finals, kinds};
    use crate::sessions::{Metadata, Tokens};
    use crate::test_util::{EnvVar, TempDir, env_guard, header, msg};

    const SAMPLE: &str = concat!(
        "{\"type\":\"session\",\"version\":3,\"id\":\"x\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"/tmp/proj\"}\n",
        "{\"type\":\"model_change\",\"modelId\":\"m\"}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Fix the bug\\nplease\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"hmm\"},{\"type\":\"text\",\"text\":\"Let me look at the bug.\"},{\"type\":\"toolCall\",\"name\":\"bash\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"toolResult\",\"content\":[{\"type\":\"text\",\"text\":\"output\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Done **fixing**.\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Now add a test\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Second reply.\"}]}}\n",
    );

    /// The sample session, loaded from a self-cleaning temp file.
    fn sample() -> Session {
        let dir = TempDir::new();
        load_lines(&dir, "sample.jsonl", SAMPLE)
    }

    /// Writes a session file made of `lines` and loads it. The temp dir
    /// only needs to live until `load` has read the file.
    fn load_lines(dir: &TempDir, name: &str, lines: &str) -> Session {
        let path = dir.write(name, lines);
        load(&path).unwrap()
    }

    /// A one-prompt session body: header plus a "hi" user message.
    fn session(ts: &str, cwd: &str) -> String {
        format!("{}{}", header(ts, cwd), msg("user", "hi"))
    }

    #[test]
    fn loads_title_cwd_and_timestamp() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.cwd, "/tmp/proj");
        assert_eq!(s.timestamp, "2026-01-01T00:00:00.000Z");
    }

    #[test]
    fn session_info_name_becomes_the_display_title() {
        // Arrange: a named session whose name differs from the first prompt.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "named.jsonl",
            concat!(
                "{\"type\":\"session\",\"timestamp\":\"t\",\"cwd\":\"/tmp\"}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Fix the bug\"}}\n",
                "{\"type\":\"session_info\",\"name\":\"Refactor auth module\"}\n",
            ),
        );

        // Act & Assert: the name wins, the prompt stays as fallback, and the
        // name is searchable.
        assert_eq!(s.name.as_deref(), Some("Refactor auth module"));
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.display_title(), "Refactor auth module");
        assert!(s.matches("refactor auth"));
    }

    #[test]
    fn the_last_session_info_name_wins_and_blank_names_are_ignored() {
        // Arrange: two names, then a blank one that must not erase the last.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "renamed.jsonl",
            concat!(
                "{\"type\":\"session\",\"timestamp\":\"t\",\"cwd\":\"/tmp\"}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
                "{\"type\":\"session_info\",\"name\":\"First name\"}\n",
                "{\"type\":\"session_info\",\"name\":\"Second name\"}\n",
                "{\"type\":\"session_info\",\"name\":\"   \"}\n",
            ),
        );

        // Act & Assert
        assert_eq!(s.display_title(), "Second name");
    }

    #[test]
    fn without_a_name_the_first_prompt_is_the_display_title() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert_eq!(s.name, None);
        assert_eq!(s.display_title(), s.title);
    }

    #[test]
    fn trailing_turn_without_a_new_prompt_is_kept() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "trailing.jsonl",
            concat!(
                "{\"type\":\"session\",\"timestamp\":\"t\",\"cwd\":\"/tmp\"}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"working\"}]}}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"final\"}]}}\n",
            ),
        );

        // Assert
        assert_eq!(finals(&s), ["final"]);
    }

    #[test]
    fn search_covers_both_sides_case_insensitively() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert!(s.matches("fix BUG"));
        assert!(s.matches("second"));
        assert!(!s.matches("output")); // tool results are not conversation
        assert!(!s.matches("hmm")); // thinking is not shown or searched
        assert!(s.matches(""));
    }

    #[test]
    fn events_cover_prompts_thinking_calls_results_and_texts() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert_eq!(
            kinds(&s),
            [
                "prompt", "thinking", "text", "call", "result", "text", "prompt", "text"
            ]
        );
    }
    #[test]
    fn events_mark_only_the_last_text_of_each_turn_as_final() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert_eq!(finals(&s), ["Done **fixing**.", "Second reply."]);
    }
    #[test]
    fn tool_calls_carry_a_key_argument_and_results_carry_errors() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "tools.jsonl",
            concat!(
                "{\"type\":\"session\",\"timestamp\":\"t\",\"cwd\":\"/tmp\"}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"timestamp\":100,\"content\":[{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"bash\",\"arguments\":{\"command\":\"cargo test\"}}]}}\n",
                "{\"type\":\"message\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"c1\",\"isError\":true,\"timestamp\":900,\"content\":[{\"type\":\"text\",\"text\":\"boom\"}]}}\n",
            ),
        );
        let events = s.events();

        // Assert
        let Some(Event::Call(call)) = events.get(1) else {
            panic!("expected a call, got {:?}", events.get(1));
        };
        assert_eq!(
            *call,
            ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                key_arg: "cargo test".into(),
                args_json: "{\n  \"command\": \"cargo test\"\n}".into(),
                timestamp: 100,
            }
        );
        assert_eq!(
            events.get(2),
            Some(&Event::ToolResult {
                call_id: "c1".into(),
                output: "boom".into(),
                is_error: true,
                timestamp: 900,
            })
        );
    }

    #[test]
    fn string_content_and_unknown_entries_are_tolerated() {
        // Arrange
        let system_line =
            "{\"type\":\"message\",\"message\":{\"role\":\"system\",\"content\":\"plain\"}}";

        // Act
        let message = parse_line(system_line).unwrap();
        let custom = parse_line("{\"type\":\"custom\"}").unwrap();
        let garbage = parse_line("not json");

        // Assert
        assert!(matches!(message, Entry::Message { .. }));
        assert!(matches!(custom, Entry::Other));
        assert!(garbage.is_none());
    }

    #[test]
    fn roles_deserialize_from_the_harness_strings() {
        // Arrange & Act & Assert: known roles map, anything else is Other.
        for (json, role) in [
            ("\"user\"", Role::User),
            ("\"assistant\"", Role::Assistant),
            ("\"toolResult\"", Role::ToolResult),
            ("\"system\"", Role::Other),
        ] {
            assert_eq!(serde_json::from_str::<Role>(json).unwrap(), role);
        }
    }

    #[test]
    fn metadata_collects_models_counts_duration_and_usage() {
        // Arrange: two assistant messages, distinct models, logged usage;
        // epoch-ms message timestamps extend past the ISO header.
        let dir = TempDir::new();
        let lines = concat!(
            "{\"type\":\"session\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"model\":\"m1\",\"timestamp\":1767225600000,\"content\":[{\"type\":\"text\",\"text\":\"ok\"},{\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"bash\"}],\"usage\":{\"input\":100,\"output\":10,\"cacheRead\":5,\"cacheWrite\":2,\"cost\":{\"total\":0.01}}}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"c1\",\"timestamp\":1767225660000,\"content\":\"done\"}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"model\":\"m2\",\"content\":[{\"type\":\"text\",\"text\":\"bye\"}],\"usage\":{\"input\":200,\"output\":20,\"cost\":{\"total\":0.02}}}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"model\":\"m1\",\"content\":[{\"type\":\"text\",\"text\":\"again\"}]}}\n",
        );
        // Act
        let s = load_lines(&dir, "meta.jsonl", lines);
        let meta = s.metadata();
        // Assert: models dedup in first-seen order; counts per role.
        assert_eq!(meta.models, ["m1", "m2"]);
        assert_eq!(meta.prompts, 1);
        assert_eq!(meta.replies, 3);
        assert_eq!(meta.tool_calls, 1);
        // Header 00:00:00 → last message timestamp 00:01:00 = 60s.
        assert_eq!(meta.duration_ms, Some(60_000));
        assert_eq!(
            meta.tokens,
            Some(Tokens {
                input: 300,
                output: 30,
                cache_read: 5,
                cache_write: 2,
            })
        );
        assert_eq!(meta.tokens.unwrap().total(), 337);
        assert!((meta.cost_usd.unwrap() - 0.03).abs() < 1e-9);
    }
    #[test]
    fn metadata_stays_empty_when_nothing_is_logged() {
        // Arrange: the plain sample has no models, usage or usable times.
        // Act
        let meta = sample().metadata().clone();
        // Assert
        assert_eq!(
            meta,
            Metadata {
                prompts: 2,
                replies: 3,
                tool_calls: 1,
                ..Metadata::default()
            }
        );
    }
    #[test]
    fn metadata_usage_tolerates_missing_counters_and_cost() {
        // Arrange: usage with only an output counter, no cost object.
        let dir = TempDir::new();
        let lines = format!(
            "{}{}{}",
            header("2026-01-01T00:00:00Z", "/tmp"),
            msg("user", "hi"),
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":\"ok\",\"usage\":{\"output\":7}}}\n",
        );
        // Act
        let meta = load_lines(&dir, "partial.jsonl", &lines).metadata().clone();
        // Assert
        assert_eq!(
            meta.tokens,
            Some(Tokens {
                output: 7,
                ..Tokens::default()
            })
        );
        assert_eq!(meta.cost_usd, None);
        assert!(meta.models.is_empty());
    }
    #[test]
    fn load_rejects_files_without_header_prompt_or_existence() {
        // Arrange
        let dir = TempDir::new();
        // No header (timestamp stays empty).
        let no_header = dir.write("a.jsonl", &msg("user", "hi"));
        // Header but no user message (title stays empty).
        let no_user = dir.write(
            "b.jsonl",
            &format!("{}{}", header("t", "/tmp"), msg("assistant", "hello")),
        );
        // A bad line aborts the whole file.
        let bad_line = dir.write(
            "c.jsonl",
            &format!("{}not json\n{}", header("t", "/tmp"), msg("user", "hi")),
        );
        let paths = [
            no_header,
            no_user,
            bad_line,
            dir.path().join("missing.jsonl"),
        ];

        for path in paths {
            // Act
            let loaded = load(&path);

            // Assert
            assert!(loaded.is_none(), "{}", path.display());
        }
    }

    #[test]
    fn unknown_roles_blocks_and_missing_content_are_skipped() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "odd.jsonl",
            &format!(
                "{}{}{}{}",
                session("t", "/tmp"),
                // Unknown block kind inside an assistant message.
                "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"mystery\"},{\"type\":\"text\",\"text\":\"ok\"}]}}\n",
                // Unknown role contributes nothing.
                msg("system", "ignored"),
                // No content field at all: empty text, no events.
                "{\"type\":\"message\",\"message\":{\"role\":\"assistant\"}}\n",
            ),
        );

        // Assert
        assert_eq!(kinds(&s), ["prompt", "text"]);
        assert!(!s.matches("ignored"));
    }

    #[test]
    fn prompts_keep_attached_images_and_assistant_string_content_becomes_text() {
        // Arrange: one image with a payload, one bare (no data logged).
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "img.jsonl",
            &format!(
                "{}{}{}{}",
                header("t", "/tmp"),
                "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"image\",\"data\":\"aGk=\",\"mimeType\":\"image/png\"},{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image\"}]}}\n",
                msg("assistant", "plain reply"),
                msg("assistant", "   "), // whitespace-only text is dropped
            ),
        );

        // Act
        let events = s.events();

        // Assert
        let Event::Prompt { text, images } = &events[0] else {
            panic!("expected a prompt, got {:?}", events[0]);
        };
        assert_eq!(text, "look");
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(images[0].data, b"hi");
        assert!(images[0].is_renderable());
        assert!(!images[1].is_renderable()); // no payload → placeholder
        assert!(
            matches!(&events[1], Event::Text { text, final_answer: true } if text == "plain reply")
        );
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn key_argument_prefers_known_keys_then_any_string() {
        use serde_json::json;

        // Arrange: (arguments, expected key arg) pairs.
        let cases = [
            (json!({"command": "ls", "path": "p"}), "ls"),
            (json!({"path": "p", "query": "q"}), "p"),
            (json!({"file_path": "f"}), "f"),
            (json!({"pattern": "rx"}), "rx"),
            (json!({"query": "q"}), "q"),
            (json!({"code": "x=1"}), "x=1"),
            (json!({"zebra": "fallback"}), "fallback"),
            (json!({"n": 1, "flag": true}), "(empty)"), // no strings: first_line fallback
            (json!("not an object"), ""),
            (json!({"command": "first\nsecond"}), "first"),
        ];

        for (args, expected) in cases {
            // Act
            let key_arg = key_argument(&args);

            // Assert
            assert_eq!(key_arg, expected, "{args}");
        }
    }

    #[test]
    fn scan_sorts_newest_first_and_skips_junk() {
        // Arrange
        let dir = TempDir::new();
        dir.write("proj-a/old.jsonl", &session("2026-01-01", "/tmp/proj"));
        dir.write("proj-b/new.jsonl", &session("2026-02-01", "/tmp/proj"));
        dir.write("proj-b/notes.txt", &session("2026-03-01", "/tmp/proj")); // wrong extension
        dir.write("proj-b/broken.jsonl", "not json\n");
        dir.write("loose-file", "ignored"); // not a directory

        // Act
        let found = scan(dir.path());
        let missing_root = scan(Path::new("/nonexistent-hsv-root"));

        // Assert
        let stamps: Vec<&str> = found.iter().map(|s| s.timestamp.as_str()).collect();
        assert_eq!(stamps, ["2026-02-01", "2026-01-01"]);
        assert!(missing_root.is_empty());
    }

    #[test]
    fn delete_removes_the_file_and_reports_missing_ones() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(&dir, "s.jsonl", &session("t", "/tmp"));

        // Act
        let first = delete(&s);
        let second = delete(&s); // already gone

        // Assert
        first.unwrap();
        assert!(!s.path.exists());
        assert!(second.is_err());
    }

    #[test]
    fn agent_dir_override_wins_over_home() {
        // Arrange
        let _lock = env_guard();
        let _home = EnvVar::set("HOME", "/home/me");
        let _agent = EnvVar::set("PI_CODING_AGENT_DIR", "/custom/agent");
        // Act
        let dir = sessions_dir();
        // Assert
        assert_eq!(dir, Some(PathBuf::from("/custom/agent/sessions")));
    }

    #[test]
    fn home_is_the_default_and_nothing_means_no_store() {
        // Arrange: no override, HOME set.
        let _lock = env_guard();
        let _agent = EnvVar::unset("PI_CODING_AGENT_DIR");
        let _home = EnvVar::set("HOME", "/home/me");
        // Act
        let from_home = sessions_dir();
        // Assert
        assert_eq!(
            from_home,
            Some(PathBuf::from("/home/me/.pi/agent/sessions"))
        );
        // Arrange: HOME unset too.
        let _home = EnvVar::unset("HOME");
        // Act
        let nowhere = sessions_dir();
        // Assert
        assert_eq!(nowhere, None);
    }
}
