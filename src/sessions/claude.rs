//! Claude Code session store (JSONL under `~/.claude/projects/`): scan,
//! parse, search. Real prompts are user entries without tool results;
//! sidechain (subagent) traffic and harness-injected meta entries stay
//! out of the conversation, mirroring what the Pi adapter keeps.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::jsonl::{
    self, AsText, Content, FromText, MetaBuilder, Usage, iso_to_ms, key_argument,
    mark_final_answers, prompt_image, text_of,
};
use super::model::{Event, Session, ToolCall, first_line};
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
    /// AI-generated display title for the session.
    #[serde(rename = "ai-title")]
    AiTitle {
        #[serde(default, rename = "aiTitle")]
        ai_title: String,
    },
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
    content: Content<Block>,
    /// Assistant messages log which model produced them.
    #[serde(default)]
    model: String,
    /// Token usage, when the harness logged it.
    #[serde(default)]
    usage: Option<Usage>,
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
        content: Content<Block>,
        #[serde(default, rename = "is_error")]
        is_error: bool,
    },
    #[serde(rename = "image")]
    Image {
        #[serde(default)]
        source: ImageSource,
    },
    #[serde(other)]
    Other,
}

/// Where an image block's bytes live. Claude embeds base64 payloads;
/// other source kinds (URLs, file ids) carry nothing we can render.
#[derive(Debug, Default, Deserialize)]
struct ImageSource {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    data: String,
    #[serde(default)]
    media_type: String,
}

impl ImageSource {
    /// The embedded bytes as a prompt image; `None` for non-base64 sources.
    fn to_prompt_image(&self) -> Option<super::model::PromptImage> {
        (self.kind == "base64").then(|| prompt_image(&self.media_type, &self.data))
    }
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

    /// All text blocks joined; thinking and tool traffic stay out.
    fn text(&self) -> String {
        text_of(self.blocks())
    }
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
        Entry::AiTitle { .. } | Entry::Other => return,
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
                output: text_of(content.blocks()),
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
        let images = blocks
            .iter()
            .filter_map(|b| match b {
                Block::Image { source } => source.to_prompt_image(),
                _ => None,
            })
            .collect();
        events.push(Event::Prompt { text, images });
    }
}

/// Folds one conversation entry into the running metadata.
fn observe(mb: &mut MetaBuilder, entry: &Entry) {
    let (line, assistant) = match entry {
        Entry::User(line) => (line, false),
        Entry::Assistant(line) => (line, true),
        Entry::AiTitle { .. } | Entry::Other => return,
    };
    if !line.in_conversation() {
        return;
    }
    mb.note_ms(line.ms());
    if assistant {
        observe_assistant(mb, line);
    } else if !has_tool_result(line.message.blocks())
        && !is_command_transcript(&line.message.text())
    {
        mb.meta.prompts += 1;
    }
}

/// Assistant entries count replies, models, tool calls and usage.
fn observe_assistant(mb: &mut MetaBuilder, line: &Line) {
    let blocks = line.message.blocks();
    if !blocks.is_empty() {
        mb.meta.replies += 1;
    }
    let model = &line.message.model;
    if !model.is_empty() && !mb.meta.models.contains(model) {
        mb.meta.models.push(model.clone());
    }
    mb.meta.tool_calls += blocks
        .iter()
        .filter(|b| matches!(b, Block::ToolUse { .. }))
        .count();
    if let Some(usage) = &line.message.usage {
        mb.add_usage(usage);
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

/// Captures the latest non-blank AI title and makes it searchable.
/// Folded over every entry so `load` carries no title-handling branches.
fn note_name(name: &mut Option<String>, haystack: &mut String, entry: &Entry) {
    if let Entry::AiTitle { ai_title } = entry {
        let n = ai_title.trim();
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
        // Junk lines are skipped, not fatal: Claude Code interleaves many
        // entry kinds and formats evolve between versions.
        let Ok(entry) = serde_json::from_str::<Entry>(&line) else {
            continue;
        };
        observe(&mut meta, &entry);
        push_entry_events(&mut events, &entry);
        note_name(&mut name, &mut haystack, &entry);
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
    Some(Session {
        harness: Harness::Claude,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Tokens;
    use crate::sessions::test_helpers::{finals, kinds};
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
    fn ai_title_becomes_the_display_title() {
        // Arrange: a session with an AI-generated title.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "titled.jsonl",
            concat!(
                "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:01.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"Fix the bug\"}}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"Find KEXP radio station URLs\"}\n",
            ),
        );

        // Act & Assert: the title wins, the prompt stays as fallback, and the
        // title is searchable.
        assert_eq!(s.name.as_deref(), Some("Find KEXP radio station URLs"));
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.display_title(), "Find KEXP radio station URLs");
        assert!(s.matches("kexp"));
    }

    #[test]
    fn the_last_ai_title_wins_and_blank_titles_are_ignored() {
        // Arrange: two titles, then a blank one that must not erase the last.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "retitled.jsonl",
            concat!(
                "{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:01.000Z\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"First title\"}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"Second title\"}\n",
                "{\"type\":\"ai-title\",\"aiTitle\":\"   \"}\n",
            ),
        );

        // Act & Assert
        assert_eq!(s.display_title(), "Second title");
    }

    #[test]
    fn without_an_ai_title_the_first_prompt_is_the_display_title() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert_eq!(s.name, None);
        assert_eq!(s.display_title(), s.title);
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
    fn prompts_keep_attached_images_and_string_content_becomes_text() {
        // Arrange: a base64 image, then a URL-source one we cannot render.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "img.jsonl",
            &format!(
                "{}{}{}",
                "{\"type\":\"user\",\"timestamp\":\"t\",\"cwd\":\"/tmp\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"image\",\"source\":{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"aGk=\"}},{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image\",\"source\":{\"type\":\"url\",\"url\":\"https://x.y/p.png\"}}]}}\n",
                assistant("t", "plain reply"),
                assistant("t", "   "), // whitespace-only text is dropped
            ),
        );

        // Act
        let events = s.events();

        // Assert
        let Event::Prompt { text, images } = &events[0] else {
            panic!("expected a prompt, got {:?}", events[0]);
        };
        assert_eq!(text, "look");
        assert_eq!(images.len(), 1); // URL sources carry no bytes
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(images[0].data, b"hi");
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
