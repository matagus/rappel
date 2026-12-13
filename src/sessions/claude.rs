//! Claude Code session store (JSONL under `~/.claude/projects/`): scan,
//! parse, search. Real prompts are user entries without tool results;
//! sidechain (subagent) traffic and harness-injected meta entries stay
//! out of the conversation, mirroring what the Pi adapter keeps.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::model::{Event, Metadata, Session, Tokens, ToolCall, first_line};
use super::pi::iso_to_ms;
use super::{Harness, SessionStore};

/// Where Claude Code keeps its sessions.
fn projects_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("projects"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude/projects"))
}

/// The Claude Code harness: JSONL files, one folder per project.
pub struct ClaudeStore;

impl ClaudeStore {
    /// Scans an explicit root instead of the configured one (tests).
    pub fn scan_at(&self, root: &Path) -> Vec<Session> {
        scan(root)
    }
}

impl SessionStore for ClaudeStore {
    fn harness(&self) -> Harness {
        Harness::Claude
    }

    fn scan(&self) -> Vec<Session> {
        projects_dir().map(|dir| scan(&dir)).unwrap_or_default()
    }

    fn delete(&self, session: &Session) -> std::io::Result<()> {
        fs::remove_file(&session.path)
    }
}

/// One JSONL line. Only user/assistant entries carry conversation;
/// everything else (summaries, snapshots, mode switches…) is ignored.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Entry {
    #[serde(rename = "user")]
    User(Line),
    #[serde(rename = "assistant")]
    Assistant(Line),
    #[serde(other)]
    Other,
}

/// The envelope around a user/assistant message.
#[derive(Debug, Deserialize)]
struct Line {
    message: Message,
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    cwd: String,
    /// Harness-injected context (command caveats, stdout): not a prompt.
    #[serde(default, rename = "isMeta")]
    is_meta: bool,
    /// Subagent traffic: kept out of the main conversation.
    #[serde(default, rename = "isSidechain")]
    is_sidechain: bool,
}

impl Line {
    /// Whether this entry belongs to the main conversation.
    fn in_conversation(&self) -> bool {
        !self.is_meta && !self.is_sidechain
    }

    fn ms(&self) -> i64 {
        iso_to_ms(&self.timestamp).unwrap_or(0)
    }
}

#[derive(Debug, Deserialize)]
struct Message {
    #[serde(default)]
    content: Content,
    /// Assistant messages log which model produced them.
    #[serde(default)]
    model: String,
    /// Token usage, when the harness logged it.
    #[serde(default)]
    usage: Option<Usage>,
}

/// Normalize string content to blocks so downstream only sees blocks.
#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum Content {
    Blocks(Vec<Block>),
    Text(#[serde(deserialize_with = "text_block")] Vec<Block>),
    #[default]
    None,
}

/// Wraps a plain-string content payload into one text block.
fn text_block<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Block>, D::Error> {
    String::deserialize(d).map(|text| vec![Block::Text { text }])
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking { thinking: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        input: serde_json::Value,
    },
    /// Tool results arrive inside *user* entries, not as their own role.
    #[serde(rename = "tool_result")]
    ToolResult {
        #[serde(default, rename = "tool_use_id")]
        tool_use_id: String,
        #[serde(default)]
        content: Content,
        #[serde(default, rename = "is_error")]
        is_error: bool,
    },
    #[serde(rename = "image")]
    Image,
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
}

impl Message {
    /// The content blocks; absent content behaves like an empty list.
    fn blocks(&self) -> &[Block] {
        match &self.content {
            Content::Blocks(blocks) | Content::Text(blocks) => blocks,
            Content::None => &[],
        }
    }

    /// All text blocks joined; thinking and tool traffic stay out.
    fn text(&self) -> String {
        text_of(self.blocks())
    }
}

/// Text blocks joined with blank lines, the model's prose-only view.
fn text_of(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Whether any block is a tool result (such user entries are not prompts).
fn has_tool_result(blocks: &[Block]) -> bool {
    blocks.iter().any(|b| matches!(b, Block::ToolResult { .. }))
}

/// Slash-command transcripts (`/clear`, `/model`…) are harness UI, not
/// conversation; they never become prompts or titles.
fn is_command_transcript(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<command-name>")
        || t.starts_with("<local-command-")
        || t.starts_with("<command-message>")
}

/// Appends the events one entry contributes, if any.
fn push_entry_events(events: &mut Vec<Event>, entry: &Entry) {
    let (line, assistant) = match entry {
        Entry::User(line) => (line, false),
        Entry::Assistant(line) => (line, true),
        Entry::Other => return,
    };
    if !line.in_conversation() {
        return;
    }
    if assistant {
        push_assistant_events(events, line);
    } else {
        push_user_events(events, line);
    }
}

/// Assistant entries contribute text, thinking and tool calls.
fn push_assistant_events(events: &mut Vec<Event>, line: &Line) {
    let ms = line.ms();
    for block in line.message.blocks() {
        match block {
            Block::Text { text } if !text.trim().is_empty() => {
                events.push(Event::Text {
                    text: text.clone(),
                    final_answer: false,
                });
            }
            Block::Thinking { thinking } if !thinking.trim().is_empty() => {
                events.push(Event::Thinking {
                    text: thinking.clone(),
                });
            }
            Block::ToolUse { id, name, input } => events.push(Event::Call(ToolCall {
                id: id.clone(),
                name: name.clone(),
                key_arg: key_argument(input),
                args_json: serde_json::to_string_pretty(input).unwrap_or_default(),
                timestamp: ms,
            })),
            _ => {}
        }
    }
}

/// User entries contribute tool results (answering earlier calls) and a
/// prompt only when they carry no tool result or slash-command transcript.
fn push_user_events(events: &mut Vec<Event>, line: &Line) {
    let blocks = line.message.blocks();
    let ms = line.ms();
    for block in blocks {
        if let Block::ToolResult {
            tool_use_id,
            content,
            is_error,
        } = block
        {
            events.push(Event::ToolResult {
                call_id: tool_use_id.clone(),
                output: content_text(content),
                is_error: *is_error,
                timestamp: ms,
            });
        }
    }
    if has_tool_result(blocks) {
        return;
    }
    let text = line.message.text();
    if !is_command_transcript(&text) {
        let images = blocks.iter().filter(|b| matches!(b, Block::Image)).count();
        events.push(Event::Prompt { text, images });
    }
}

/// The prose inside a tool-result payload, whatever shape it took.
fn content_text(content: &Content) -> String {
    match content {
        Content::Blocks(blocks) | Content::Text(blocks) => text_of(blocks),
        Content::None => String::new(),
    }
}

fn mark_final_answers(events: &mut [Event]) {
    let mut pending: Option<&mut bool> = None;
    for event in events {
        match event {
            Event::Text { final_answer, .. } => pending = Some(final_answer),
            Event::Prompt { .. } => {
                if let Some(flag) = pending.take() {
                    *flag = true;
                }
            }
            _ => {}
        }
    }
    if let Some(flag) = pending {
        *flag = true;
    }
}

fn key_argument(arguments: &serde_json::Value) -> String {
    const PREFERRED: [&str; 6] = ["command", "path", "file_path", "pattern", "query", "code"];
    let Some(map) = arguments.as_object() else {
        return String::new();
    };
    // BTreeMap key order makes the fallback deterministic.
    let value = PREFERRED
        .iter()
        .filter_map(|key| map.get(*key))
        .chain(map.values())
        .find_map(|v| v.as_str())
        .unwrap_or("");
    first_line(value)
}

/// Stream metadata over conversation entries only.
#[derive(Default)]
struct MetaBuilder {
    meta: Metadata,
    first_ms: Option<i64>,
    last_ms: Option<i64>,
}

impl MetaBuilder {
    fn observe(&mut self, entry: &Entry) {
        let (line, assistant) = match entry {
            Entry::User(line) => (line, false),
            Entry::Assistant(line) => (line, true),
            Entry::Other => return,
        };
        if !line.in_conversation() {
            return;
        }
        self.note_ms(line.ms());
        if assistant {
            self.observe_assistant(line);
        } else if !has_tool_result(line.message.blocks())
            && !is_command_transcript(&line.message.text())
        {
            self.meta.prompts += 1;
        }
    }

    /// Assistant entries count replies, models, tool calls and usage.
    fn observe_assistant(&mut self, line: &Line) {
        let blocks = line.message.blocks();
        if !blocks.is_empty() {
            self.meta.replies += 1;
        }
        let model = &line.message.model;
        if !model.is_empty() && !self.meta.models.contains(model) {
            self.meta.models.push(model.clone());
        }
        self.meta.tool_calls += blocks
            .iter()
            .filter(|b| matches!(b, Block::ToolUse { .. }))
            .count();
        if let Some(usage) = &line.message.usage {
            let tokens = self.meta.tokens.get_or_insert_with(Tokens::default);
            tokens.input += usage.input_tokens;
            tokens.output += usage.output_tokens;
            tokens.cache_read += usage.cache_read_input_tokens;
            tokens.cache_write += usage.cache_creation_input_tokens;
        }
    }

    fn note_ms(&mut self, ms: i64) {
        if ms <= 0 {
            return;
        }
        self.first_ms = Some(self.first_ms.map_or(ms, |f| f.min(ms)));
        self.last_ms = Some(self.last_ms.map_or(ms, |l| l.max(ms)));
    }

    fn finish(mut self) -> Metadata {
        self.meta.duration_ms = match (self.first_ms, self.last_ms) {
            (Some(first), Some(last)) if last > first => Some(last - first),
            _ => None,
        };
        self.meta
    }
}

/// Folds one conversation entry into the load-time accumulators.
fn observe_line(
    line: &Line,
    is_user: bool,
    cwd: &mut String,
    timestamp: &mut String,
    title: &mut String,
    haystack: &mut String,
) {
    if cwd.is_empty() && !line.cwd.is_empty() {
        *cwd = line.cwd.clone();
    }
    if timestamp.is_empty() && !line.timestamp.is_empty() {
        *timestamp = line.timestamp.clone();
    }
    let text = line.message.text();
    if is_user {
        if has_tool_result(line.message.blocks()) || is_command_transcript(&text) {
            return; // tool output and slash commands are not conversation
        }
        if title.is_empty() && !text.trim().is_empty() {
            *title = first_line(&text);
        }
    }
    haystack.push_str(&text.to_lowercase());
    haystack.push('\n');
}

pub fn load(path: &Path) -> Option<Session> {
    let file = fs::File::open(path).ok()?;
    let mut cwd = String::new();
    let mut timestamp = String::new();
    let mut title = String::new();
    let mut haystack = String::new();
    let mut events = Vec::new();
    let mut meta = MetaBuilder::default();
    for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
        let Ok(line) = line else { break };
        // Junk lines are skipped, not fatal: Claude Code interleaves many
        // entry kinds and formats evolve between versions.
        let Ok(entry) = serde_json::from_str::<Entry>(&line) else {
            continue;
        };
        meta.observe(&entry);
        push_entry_events(&mut events, &entry);
        match &entry {
            Entry::User(line) if line.in_conversation() => {
                observe_line(
                    line,
                    true,
                    &mut cwd,
                    &mut timestamp,
                    &mut title,
                    &mut haystack,
                );
            }
            Entry::Assistant(line) if line.in_conversation() => {
                observe_line(
                    line,
                    false,
                    &mut cwd,
                    &mut timestamp,
                    &mut title,
                    &mut haystack,
                );
            }
            _ => {}
        }
    }
    mark_final_answers(&mut events);
    if timestamp.is_empty() || title.is_empty() {
        return None;
    }
    Some(Session::new(
        Harness::Claude,
        path.to_path_buf(),
        cwd,
        timestamp,
        title,
        haystack,
        events,
        meta.finish(),
    ))
}

/// Scans every project folder under `root`, newest sessions first.
pub fn scan(root: &Path) -> Vec<Session> {
    let mut sessions = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return sessions;
    };
    for project in projects.flatten() {
        let Ok(files) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|e| e == "jsonl")
                && let Some(session) = load(&path)
            {
                sessions.push(session);
            }
        }
    }
    sessions.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    /// A user entry with plain-string content.
    fn user(ts: &str, cwd: &str, text: &str) -> String {
        let content = serde_json::to_string(text).unwrap();
        format!(
            "{{\"type\":\"user\",\"timestamp\":\"{ts}\",\"cwd\":\"{cwd}\",\"message\":{{\"role\":\"user\",\"content\":{content}}}}}\n"
        )
    }

    /// An assistant entry with a single text block.
    fn assistant(ts: &str, text: &str) -> String {
        format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"cwd\":\"/tmp/proj\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-opus-4-6\",\"content\":[{{\"type\":\"text\",\"text\":{text}}}]}}}}\n",
            text = serde_json::to_string(text).unwrap()
        )
    }

    const SAMPLE: &str = concat!(
        "{\"type\":\"summary\",\"summary\":\"ignored\"}\n",
        "{\"type\":\"user\",\"isMeta\":true,\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"<local-command-caveat>noise\"}}\n",
        "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:01.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"Fix the bug\\nplease\"}}\n",
        "{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:00:02.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"assistant\",\"model\":\"claude-opus-4-6\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_read_input_tokens\":2,\"cache_creation_input_tokens\":1},\"content\":[{\"type\":\"thinking\",\"thinking\":\"hmm\"},{\"type\":\"text\",\"text\":\"Let me look.\"},{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Bash\",\"input\":{\"command\":\"cargo test\"}}]}}\n",
        "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:03.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"content\":\"output\",\"is_error\":false}]}}\n",
        "{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:00:04.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"assistant\",\"model\":\"claude-opus-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"Done **fixing**.\"}]}}\n",
        "{\"type\":\"user\",\"isSidechain\":true,\"timestamp\":\"2026-01-01T00:00:05.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"subagent chatter\"}}\n",
        "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:06.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"Now add a test\"}}\n",
        "{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:00:07.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"Second reply.\"}]}}\n",
    );

    /// The sample session, loaded from a self-cleaning temp file.
    fn sample() -> Session {
        let dir = TempDir::new();
        load_lines(&dir, "sample.jsonl", SAMPLE)
    }

    fn load_lines(dir: &TempDir, name: &str, lines: &str) -> Session {
        let path = dir.write(name, lines);
        load(&path).unwrap()
    }

    /// Short label per event kind, for order assertions.
    fn kinds(s: &Session) -> Vec<&'static str> {
        s.events()
            .iter()
            .map(|e| match e {
                Event::Prompt { .. } => "prompt",
                Event::Thinking { .. } => "thinking",
                Event::Text { .. } => "text",
                Event::Call(_) => "call",
                Event::ToolResult { .. } => "result",
            })
            .collect()
    }

    /// The texts flagged as final answers, in order.
    fn finals(s: &Session) -> Vec<&str> {
        s.events()
            .iter()
            .filter_map(|e| match e {
                Event::Text {
                    text,
                    final_answer: true,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn loads_title_cwd_and_timestamp_from_the_first_entries() {
        // Arrange & Act
        let s = sample();

        // Assert: meta entries never provide the title or timestamp.
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.cwd, "/tmp/proj");
        assert_eq!(s.timestamp, "2026-01-01T00:00:01.000Z");
        assert_eq!(s.harness, Harness::Claude);
    }

    #[test]
    fn events_cover_prompts_thinking_calls_results_and_texts() {
        // Arrange & Act
        let s = sample();

        // Assert: sidechain and meta entries contribute nothing.
        assert_eq!(
            kinds(&s),
            [
                "prompt", "thinking", "text", "call", "result", "text", "prompt", "text"
            ]
        );
        assert_eq!(finals(&s), ["Done **fixing**.", "Second reply."]);
    }

    #[test]
    fn search_covers_both_sides_but_not_tools_thinking_or_sidechains() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert!(s.matches("fix BUG"));
        assert!(s.matches("second"));
        assert!(!s.matches("output")); // tool results are not conversation
        assert!(!s.matches("hmm")); // thinking is not searched
        assert!(!s.matches("subagent")); // sidechains stay out
        assert!(!s.matches("caveat")); // meta entries stay out
        assert!(s.matches(""));
    }

    #[test]
    fn metadata_counts_models_tokens_and_duration() {
        // Arrange & Act
        let s = sample();
        let meta = s.metadata();

        // Assert
        assert_eq!(meta.models, ["claude-opus-4-6", "claude-sonnet-4-6"]);
        assert_eq!(meta.prompts, 2);
        assert_eq!(meta.replies, 3);
        assert_eq!(meta.tool_calls, 1);
        assert_eq!(meta.duration_ms, Some(6_000));
        assert_eq!(
            meta.tokens,
            Some(Tokens {
                input: 10,
                output: 5,
                cache_read: 2,
                cache_write: 1,
            })
        );
        assert_eq!(meta.cost_usd, None); // Claude logs no per-message cost
    }

    #[test]
    fn tool_results_match_calls_and_carry_errors_and_list_content() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "tools.jsonl",
            &format!(
                "{}{}{}{}",
                user("2026-01-01T00:00:00Z", "/tmp", "hi"),
                "{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Bash\",\"input\":{\"command\":\"cargo test\"}}]}}\n",
                "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:02Z\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"is_error\":true,\"content\":[{\"type\":\"text\",\"text\":\"boom\"},{\"type\":\"text\",\"text\":\"bang\"}]}]}}\n",
                // A user entry mixing a result with text is still not a prompt.
                "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:03Z\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t2\",\"content\":\"ok\"},{\"type\":\"text\",\"text\":\"extra\"}]}}\n",
            ),
        );

        // Act
        let events = s.events();

        // Assert
        let Some(Event::Call(call)) = events.get(1) else {
            panic!("expected a call, got {:?}", events.get(1));
        };
        assert_eq!(call.id, "t1");
        assert_eq!(call.name, "Bash");
        assert_eq!(call.key_arg, "cargo test");
        assert_eq!(call.timestamp, iso_to_ms("2026-01-01T00:00:01Z").unwrap());
        let Some(Event::ToolResult {
            call_id,
            output,
            is_error,
            timestamp,
        }) = events.get(2)
        else {
            panic!("expected a result, got {:?}", events.get(2));
        };
        assert_eq!(call_id, "t1");
        assert_eq!(output, "boom\n\nbang");
        assert!(is_error);
        assert_eq!(*timestamp, iso_to_ms("2026-01-01T00:00:02Z").unwrap());
        assert_eq!(kinds(&s), ["prompt", "call", "result", "result"]);
        assert_eq!(s.metadata().prompts, 1);
        assert!(!s.matches("extra")); // result-entry text is not conversation
    }

    #[test]
    fn prompts_count_images_and_string_content_becomes_text() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "img.jsonl",
            &format!(
                "{}{}{}",
                "{\"type\":\"user\",\"timestamp\":\"t\",\"cwd\":\"/tmp\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"image\"},{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image\"}]}}\n",
                assistant("t", "plain reply"),
                assistant("t", "   "), // whitespace-only text is dropped
            ),
        );

        // Act
        let events = s.events();

        // Assert
        assert!(matches!(&events[0], Event::Prompt { text, images: 2 } if text == "look"));
        assert!(
            matches!(&events[1], Event::Text { text, final_answer: true } if text == "plain reply")
        );
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn slash_command_entries_are_not_prompts_or_titles() {
        // Arrange: a /clear transcript, then a real prompt.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "cmd.jsonl",
            &format!(
                "{}{}{}{}",
                user(
                    "2026-01-01T00:00:00Z",
                    "/tmp",
                    "<command-name>/clear</command-name>\n<command-message>clear</command-message>"
                ),
                "{\"type\":\"system\",\"subtype\":\"local_command\",\"content\":\"<local-command-stdout></local-command-stdout>\",\"timestamp\":\"2026-01-01T00:00:00.500Z\"}\n",
                user("2026-01-01T00:00:01Z", "/tmp", "real question"),
                assistant("2026-01-01T00:00:02Z", "real answer"),
            ),
        );

        // Assert
        assert_eq!(s.title, "real question");
        assert_eq!(kinds(&s), ["prompt", "text"]);
        assert_eq!(s.metadata().prompts, 1);
        assert!(!s.matches("command-name"));
        assert!(s.matches("real"));
    }

    #[test]
    fn junk_lines_are_skipped_without_rejecting_the_session() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "junk.jsonl",
            &format!(
                "not json\n{}{}\n{}",
                user("2026-01-01T00:00:00Z", "/tmp", "hi"),
                "{\"type\":\"queue-operation\"}",
                assistant("2026-01-01T00:00:01Z", "hello"),
            ),
        );

        // Assert
        assert_eq!(kinds(&s), ["prompt", "text"]);
    }

    #[test]
    fn load_rejects_files_without_prompt_timestamp_or_existence() {
        // Arrange
        let dir = TempDir::new();
        // No timestamped entry at all.
        let no_ts = dir.write(
            "a.jsonl",
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        );
        // Timestamps but no real prompt (only meta/sidechain/tool traffic).
        let no_prompt = dir.write(
            "b.jsonl",
            &format!(
                "{}{}",
                "{\"type\":\"user\",\"isMeta\":true,\"timestamp\":\"t\",\"message\":{\"role\":\"user\",\"content\":\"caveat\"}}\n",
                "{\"type\":\"user\",\"timestamp\":\"t\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"x\",\"content\":\"out\"}]}}\n",
            ),
        );
        let paths = [no_ts, no_prompt, dir.path().join("missing.jsonl")];

        for path in paths {
            // Act
            let loaded = load(&path);

            // Assert
            assert!(loaded.is_none(), "{}", path.display());
        }
    }

    #[test]
    fn scan_sorts_newest_first_and_skips_junk() {
        // Arrange
        let dir = TempDir::new();
        dir.write(
            "-tmp-old/old.jsonl",
            &user("2026-01-01T00:00:00Z", "/tmp/old", "hi"),
        );
        dir.write(
            "-tmp-new/new.jsonl",
            &user("2026-02-01T00:00:00Z", "/tmp/new", "hi"),
        );
        dir.write("-tmp-new/notes.txt", "ignored"); // wrong extension
        dir.write("-tmp-new/broken.jsonl", "not json\n");
        dir.write("loose-file", "ignored"); // not a directory

        // Act
        let found = scan(dir.path());
        let missing_root = scan(Path::new("/nonexistent-rappel-root"));

        // Assert
        let stamps: Vec<&str> = found.iter().map(|s| s.timestamp.as_str()).collect();
        assert_eq!(stamps, ["2026-02-01T00:00:00Z", "2026-01-01T00:00:00Z"]);
        assert!(found.iter().all(|s| s.harness == Harness::Claude));
        assert!(missing_root.is_empty());
    }

    #[test]
    fn delete_removes_the_file_and_reports_missing_ones() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(&dir, "s.jsonl", &user("t", "/tmp", "hi"));

        // Act
        let first = ClaudeStore.delete(&s);
        let second = ClaudeStore.delete(&s); // already gone

        // Assert
        first.unwrap();
        assert!(!s.path.exists());
        assert!(second.is_err());
    }

    #[test]
    fn config_dir_override_wins_over_home() {
        // Arrange
        let _lock = env_guard();
        let _home = EnvVar::set("HOME", "/home/me");
        let _config = EnvVar::set("CLAUDE_CONFIG_DIR", "/custom/claude");

        // Act
        let dir = projects_dir();

        // Assert
        assert_eq!(dir, Some(PathBuf::from("/custom/claude/projects")));
    }

    #[test]
    fn home_is_the_default_and_nothing_means_no_store() {
        // Arrange: no override, HOME set.
        let _lock = env_guard();
        let _config = EnvVar::unset("CLAUDE_CONFIG_DIR");
        let _home = EnvVar::set("HOME", "/home/me");

        // Act
        let from_home = projects_dir();

        // Assert
        assert_eq!(from_home, Some(PathBuf::from("/home/me/.claude/projects")));

        // Arrange: HOME unset too.
        let _home = EnvVar::unset("HOME");

        // Act
        let nowhere = projects_dir();

        // Assert
        assert_eq!(nowhere, None);
    }
}
