//! Codex CLI session store (rollout JSONL under `~/.codex/sessions/`):
//! scan, parse, search. The conversation comes from `response_item`
//! payloads; `event_msg` entries duplicate them and stay out except for
//! token snapshots. Harness-injected context (environment, instructions,
//! developer messages) never becomes a prompt, mirroring what the Pi and
//! Claude adapters keep.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::model::{Event, Metadata, Session, Tokens, ToolCall, first_line, squeeze_line};
use super::pi::iso_to_ms;
use super::{Harness, SessionStore};

/// Where Codex keeps its sessions (`$CODEX_HOME` defaults to `~/.codex`).
fn sessions_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CODEX_HOME") {
        return Some(PathBuf::from(dir).join("sessions"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex/sessions"))
}

/// The Codex CLI harness: one rollout JSONL per session, filed by date.
pub struct CodexStore;

impl CodexStore {
    /// Scans an explicit root instead of the configured one (tests).
    pub fn scan_at(&self, root: &Path) -> Vec<Session> {
        scan(root)
    }
}

impl SessionStore for CodexStore {
    fn harness(&self) -> Harness {
        Harness::Codex
    }

    fn scan(&self) -> Vec<Session> {
        sessions_dir().map(|dir| scan(&dir)).unwrap_or_default()
    }

    fn delete(&self, session: &Session) -> std::io::Result<()> {
        fs::remove_file(&session.path)
    }
}

/// One rollout line: a write timestamp around a tagged payload.
#[derive(Debug, Deserialize)]
struct Line {
    #[serde(default)]
    timestamp: String,
    #[serde(flatten)]
    entry: Entry,
}

/// Only these kinds carry information; the rest is bookkeeping.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Entry {
    #[serde(rename = "session_meta")]
    SessionMeta { payload: SessionMeta },
    #[serde(rename = "turn_context")]
    TurnContext { payload: TurnContext },
    #[serde(rename = "response_item")]
    ResponseItem { payload: Item },
    #[serde(rename = "event_msg")]
    EventMsg { payload: EventMsg },
    #[serde(other)]
    Other,
}

/// The session header: where and when the session started.
#[derive(Debug, Deserialize)]
struct SessionMeta {
    #[serde(default)]
    cwd: String,
    /// Session start; the envelope timestamp is when the line was written.
    #[serde(default)]
    timestamp: String,
}

/// Per-turn settings; the model is the only bit the reader shows.
#[derive(Debug, Deserialize)]
struct TurnContext {
    #[serde(default)]
    model: String,
}

/// A `response_item` payload: the canonical conversation record.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Item {
    #[serde(rename = "message")]
    Message {
        role: String,
        #[serde(default)]
        content: Vec<Block>,
    },
    #[serde(rename = "reasoning")]
    Reasoning {
        #[serde(default)]
        summary: Vec<Summary>,
    },
    #[serde(rename = "function_call")]
    FunctionCall {
        #[serde(default)]
        name: String,
        /// Arguments arrive as a JSON *string*, not an object.
        #[serde(default)]
        arguments: String,
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "function_call_output")]
    FunctionCallOutput {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        output: Value,
    },
    #[serde(other)]
    Other,
}

/// Message content blocks; images only matter for the prompt count.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Block {
    #[serde(rename = "input_text")]
    InputText { text: String },
    #[serde(rename = "output_text")]
    OutputText { text: String },
    #[serde(rename = "input_image")]
    InputImage,
    #[serde(other)]
    Other,
}

/// One reasoning summary chunk.
#[derive(Debug, Deserialize)]
struct Summary {
    #[serde(default)]
    text: String,
}

/// `event_msg` payloads duplicate the conversation; only the cumulative
/// token snapshot is worth keeping.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum EventMsg {
    #[serde(rename = "token_count")]
    TokenCount {
        #[serde(default)]
        info: Option<TokenInfo>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct TokenInfo {
    #[serde(default)]
    total_token_usage: Option<Usage>,
}

/// Cumulative usage; `input_tokens` includes the cached share.
#[derive(Debug, Default, Deserialize)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

/// Text blocks joined with blank lines, the model's prose-only view.
fn text_of(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::InputText { text } | Block::OutputText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Harness-injected user context (environment, AGENTS.md instructions)
/// is not a prompt, mirroring the Claude adapter's meta entries.
fn is_injected_context(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<environment_context>") || t.starts_with("<user_instructions>")
}

/// Appends the events one response item contributes, if any. Developer
/// messages and unknown items are harness traffic, not conversation.
fn push_item_events(events: &mut Vec<Event>, item: &Item, ms: i64) {
    match item {
        Item::Message { role, content } if role == "user" => push_prompt(events, content),
        Item::Message { role, content } if role == "assistant" => push_texts(events, content),
        Item::Reasoning { summary } => push_thinking(events, summary),
        Item::FunctionCall {
            name,
            arguments,
            call_id,
        } => {
            let args = parse_arguments(arguments);
            events.push(Event::Call(ToolCall {
                id: call_id.clone(),
                name: name.clone(),
                key_arg: key_argument(&args),
                args_json: serde_json::to_string_pretty(&args).unwrap_or_default(),
                timestamp: ms,
            }));
        }
        Item::FunctionCallOutput { call_id, output } => events.push(Event::ToolResult {
            call_id: call_id.clone(),
            output: output_text(output),
            is_error: output_is_error(output),
            timestamp: ms,
        }),
        _ => {}
    }
}

/// User messages contribute a prompt unless they are injected context.
fn push_prompt(events: &mut Vec<Event>, content: &[Block]) {
    let text = text_of(content);
    if text.trim().is_empty() || is_injected_context(&text) {
        return;
    }
    let images = content
        .iter()
        .filter(|b| matches!(b, Block::InputImage))
        .count();
    events.push(Event::Prompt { text, images });
}

/// Assistant messages contribute one text event per non-empty block.
fn push_texts(events: &mut Vec<Event>, content: &[Block]) {
    for block in content {
        if let Block::OutputText { text } = block
            && !text.trim().is_empty()
        {
            events.push(Event::Text {
                text: text.clone(),
                final_answer: false,
            });
        }
    }
}

/// Reasoning summaries become one thinking event; opaque content stays out.
fn push_thinking(events: &mut Vec<Event>, summary: &[Summary]) {
    let text = summary
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !text.trim().is_empty() {
        events.push(Event::Thinking { text });
    }
}

/// Arguments arrive as a JSON string; junk stays verbatim as a string.
fn parse_arguments(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| Value::String(arguments.to_string()))
}

/// The first meaningful argument for the one-line preview. Codex names
/// differ per tool: `cmd`/`command` (exec/shell), `path`, `patch`…
fn key_argument(arguments: &Value) -> String {
    const PREFERRED: [&str; 7] = [
        "cmd",
        "command",
        "path",
        "file_path",
        "pattern",
        "query",
        "patch",
    ];
    let Some(map) = arguments.as_object() else {
        return squeeze_line(arguments.as_str().unwrap_or_default());
    };
    // BTreeMap key order makes the fallback deterministic.
    let value = PREFERRED
        .iter()
        .filter_map(|key| map.get(*key))
        .chain(map.values())
        .find_map(argument_preview)
        .unwrap_or_default();
    // Not first_line: argv previews may legitimately start with a path.
    squeeze_line(&value)
}

/// Strings pass through; argv arrays join into the command line.
fn argument_preview(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Array(items) => {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// Tool outputs are plain strings today; structured payloads wrap text
/// blocks (`text`) or a `content` array, so unwrap those instead of
/// dumping raw JSON.
fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Array(items) => items
            .iter()
            .map(output_text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(map) => object_output_text(map, output),
        other => other.to_string(),
    }
}

/// The prose inside a structured output: a text block, nested content,
/// or the raw JSON as a last resort.
fn object_output_text(map: &serde_json::Map<String, Value>, output: &Value) -> String {
    if let Some(text) = map.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    match map.get("content") {
        Some(content) => output_text(content),
        None => output.to_string(),
    }
}

/// Structured outputs flag failure explicitly; exec prose does not.
fn output_is_error(output: &Value) -> bool {
    output.get("success") == Some(&Value::Bool(false))
}

/// The last text before the next prompt (or the end) is the final answer.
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

/// Stream metadata over the rollout: models from turn contexts, counts
/// from conversation items, tokens from the last cumulative snapshot.
#[derive(Default)]
struct MetaBuilder {
    meta: Metadata,
    first_ms: Option<i64>,
    last_ms: Option<i64>,
}

impl MetaBuilder {
    fn observe(&mut self, entry: &Entry) {
        match entry {
            Entry::SessionMeta { payload } => {
                if let Some(ms) = iso_to_ms(&payload.timestamp) {
                    self.note_ms(ms);
                }
            }
            Entry::TurnContext { payload } => {
                let model = &payload.model;
                if !model.is_empty() && !self.meta.models.contains(model) {
                    self.meta.models.push(model.clone());
                }
            }
            Entry::ResponseItem { payload } => self.observe_item(payload),
            Entry::EventMsg {
                payload: EventMsg::TokenCount { info },
            } => self.observe_tokens(info.as_ref()),
            _ => {}
        }
    }

    /// Conversation items count prompts, replies and tool calls.
    fn observe_item(&mut self, item: &Item) {
        match item {
            Item::Message { role, content } if role == "user" => {
                let text = text_of(content);
                if !text.trim().is_empty() && !is_injected_context(&text) {
                    self.meta.prompts += 1;
                }
            }
            Item::Message { role, content } if role == "assistant" => {
                if !content.is_empty() {
                    self.meta.replies += 1;
                }
            }
            Item::FunctionCall { .. } => self.meta.tool_calls += 1,
            _ => {}
        }
    }

    /// Snapshots are cumulative: the last one replaces, never sums.
    fn observe_tokens(&mut self, info: Option<&TokenInfo>) {
        let Some(usage) = info.and_then(|i| i.total_token_usage.as_ref()) else {
            return;
        };
        self.meta.tokens = Some(Tokens {
            input: usage.input_tokens.saturating_sub(usage.cached_input_tokens),
            output: usage.output_tokens,
            cache_read: usage.cached_input_tokens,
            cache_write: 0, // Codex logs no cache-write counter
        });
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

/// Folds one line into the header fields and the search haystack.
fn observe_line(
    line: &Line,
    cwd: &mut String,
    timestamp: &mut String,
    title: &mut String,
    haystack: &mut String,
) {
    observe_header(line, cwd, timestamp);
    if let Entry::ResponseItem {
        payload: Item::Message { role, content },
    } = &line.entry
        && (role == "user" || role == "assistant")
    {
        observe_message(role, content, title, haystack);
    }
}

/// Header fields come from the first `session_meta`; without one, the
/// first envelope timestamp carries the date.
fn observe_header(line: &Line, cwd: &mut String, timestamp: &mut String) {
    if let Entry::SessionMeta { payload } = &line.entry {
        if cwd.is_empty() && !payload.cwd.is_empty() {
            *cwd = payload.cwd.clone();
        }
        if timestamp.is_empty() && !payload.timestamp.is_empty() {
            *timestamp = payload.timestamp.clone();
        }
    }
    if timestamp.is_empty() && !line.timestamp.is_empty() {
        *timestamp = line.timestamp.clone();
    }
}

/// Conversation text feeds the title and the search haystack; injected
/// context is not conversation.
fn observe_message(role: &str, content: &[Block], title: &mut String, haystack: &mut String) {
    let text = text_of(content);
    if role == "user" {
        if is_injected_context(&text) {
            return;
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
        // Junk lines are skipped, not fatal: rollouts interleave many
        // payload kinds and formats evolve between Codex versions.
        let Ok(line) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        let ms = iso_to_ms(&line.timestamp).unwrap_or(0);
        meta.note_ms(ms);
        meta.observe(&line.entry);
        if let Entry::ResponseItem { payload } = &line.entry {
            push_item_events(&mut events, payload, ms);
        }
        observe_line(&line, &mut cwd, &mut timestamp, &mut title, &mut haystack);
    }
    mark_final_answers(&mut events);
    if timestamp.is_empty() || title.is_empty() {
        return None;
    }
    Some(Session::new(
        Harness::Codex,
        path.to_path_buf(),
        cwd,
        timestamp,
        title,
        haystack,
        events,
        meta.finish(),
    ))
}

/// Scans the date tree (`YYYY/MM/DD/rollout-*.jsonl`) under `root`,
/// newest sessions first.
pub fn scan(root: &Path) -> Vec<Session> {
    let mut sessions = Vec::new();
    collect(root, &mut sessions);
    sessions.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    sessions
}

/// Walks nested directories; rollouts live three levels deep but the
/// layout is Codex's to change, so recurse instead of hard-coding it.
fn collect(dir: &Path, sessions: &mut Vec<Session>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, sessions);
        } else if path.extension().is_some_and(|e| e == "jsonl")
            && let Some(session) = load(&path)
        {
            sessions.push(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    /// A session header line with the given start timestamp and cwd.
    fn meta(ts: &str, cwd: &str) -> String {
        format!(
            "{{\"type\":\"session_meta\",\"timestamp\":\"{ts}\",\"payload\":{{\"id\":\"s1\",\"timestamp\":\"{ts}\",\"cwd\":\"{cwd}\",\"cli_version\":\"0.116.0\"}}}}\n"
        )
    }

    /// Wraps a payload as a response_item line.
    fn item(ts: &str, payload: &str) -> String {
        format!("{{\"type\":\"response_item\",\"timestamp\":\"{ts}\",\"payload\":{payload}}}\n")
    }

    /// A user message with plain-text content.
    fn user(ts: &str, text: &str) -> String {
        item(
            ts,
            &format!(
                "{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":{}}}]}}",
                serde_json::to_string(text).unwrap()
            ),
        )
    }

    /// An assistant message with a single text block.
    fn assistant(ts: &str, text: &str) -> String {
        item(
            ts,
            &format!(
                "{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":{}}}]}}",
                serde_json::to_string(text).unwrap()
            ),
        )
    }

    const SAMPLE: &str = concat!(
        "not json\n",
        "{\"type\":\"session_meta\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"payload\":{\"id\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"/tmp/proj\",\"cli_version\":\"0.116.0\"}}\n",
        "{\"type\":\"turn_context\",\"timestamp\":\"2026-01-01T00:00:00.500Z\",\"payload\":{\"model\":\"gpt-5-codex\",\"cwd\":\"/tmp/proj\"}}\n",
        // Developer instructions and injected environment: never conversation.
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:00.600Z\",\"payload\":{\"type\":\"message\",\"role\":\"developer\",\"content\":[{\"type\":\"input_text\",\"text\":\"<permissions instructions>sandbox noise\"}]}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:00.700Z\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"<environment_context>\\n  <cwd>/tmp/proj</cwd>\\n</environment_context>\"}]}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:01.000Z\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Fix the bug\\nplease\"}]}}\n",
        // event_msg duplicates of the prompt: ignored.
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:01.001Z\",\"payload\":{\"type\":\"user_message\",\"message\":\"Fix the bug\\nplease\",\"images\":[]}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:02.000Z\",\"payload\":{\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"hmm\"}],\"encrypted_content\":\"opaque\"}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:02.500Z\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Let me look.\"}]}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:02.600Z\",\"payload\":{\"type\":\"function_call\",\"name\":\"exec_command\",\"arguments\":\"{\\\"cmd\\\":\\\"cargo test\\\"}\",\"call_id\":\"c1\"}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:03.000Z\",\"payload\":{\"type\":\"function_call_output\",\"call_id\":\"c1\",\"output\":\"Process exited with code 0\\nOutput:\\nok\"}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:03.100Z\",\"payload\":{\"type\":\"exec_command_end\",\"call_id\":\"c1\",\"aggregated_output\":\"ok\"}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:03.200Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":10,\"cached_input_tokens\":2,\"output_tokens\":5,\"reasoning_output_tokens\":1,\"total_tokens\":15},\"last_token_usage\":{\"input_tokens\":10,\"cached_input_tokens\":2,\"output_tokens\":5}}}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:04.000Z\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done **fixing**.\"}]}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:04.001Z\",\"payload\":{\"type\":\"agent_message\",\"message\":\"Done **fixing**.\"}}\n",
        // A second turn on another model.
        "{\"type\":\"turn_context\",\"timestamp\":\"2026-01-01T00:00:05.000Z\",\"payload\":{\"model\":\"o4-mini\"}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:06.000Z\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Now add a test\"}]}}\n",
        "{\"type\":\"response_item\",\"timestamp\":\"2026-01-01T00:00:07.000Z\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Second reply.\"}]}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:07.500Z\",\"payload\":{\"type\":\"task_complete\",\"last_agent_message\":\"Second reply.\"}}\n",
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
    fn loads_title_cwd_and_timestamp_from_the_session_header() {
        // Arrange & Act
        let s = sample();

        // Assert: injected context never provides the title.
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.cwd, "/tmp/proj");
        assert_eq!(s.timestamp, "2026-01-01T00:00:00.000Z");
        assert_eq!(s.harness, Harness::Codex);
    }

    #[test]
    fn events_cover_prompts_thinking_calls_results_and_texts() {
        // Arrange & Act
        let s = sample();

        // Assert: event_msg duplicates contribute nothing.
        assert_eq!(
            kinds(&s),
            [
                "prompt", "thinking", "text", "call", "result", "text", "prompt", "text"
            ]
        );
        assert_eq!(finals(&s), ["Done **fixing**.", "Second reply."]);
    }

    #[test]
    fn search_covers_both_sides_but_not_tools_thinking_or_injected_context() {
        // Arrange & Act
        let s = sample();

        // Assert
        assert!(s.matches("fix BUG"));
        assert!(s.matches("second"));
        assert!(!s.matches("output")); // tool results are not conversation
        assert!(!s.matches("cargo")); // tool arguments are not conversation
        assert!(!s.matches("hmm")); // thinking is not searched
        assert!(!s.matches("sandbox")); // developer messages stay out
        assert!(!s.matches("environment_context")); // injected context stays out
        assert!(s.matches(""));
    }

    #[test]
    fn metadata_counts_models_tokens_and_duration() {
        // Arrange & Act
        let s = sample();
        let meta = s.metadata();

        // Assert: models come from turn contexts, in first-seen order.
        assert_eq!(meta.models, ["gpt-5-codex", "o4-mini"]);
        assert_eq!(meta.prompts, 2);
        assert_eq!(meta.replies, 3);
        assert_eq!(meta.tool_calls, 1);
        assert_eq!(meta.duration_ms, Some(7_500));
        // Cached input is split out of the input counter.
        assert_eq!(
            meta.tokens,
            Some(Tokens {
                input: 8,
                output: 5,
                cache_read: 2,
                cache_write: 0,
            })
        );
        assert_eq!(meta.cost_usd, None); // Codex logs no per-message cost
    }

    #[test]
    fn tool_calls_join_argv_arrays_and_results_unwrap_structured_output() {
        // Arrange: an argv array and a structured failure.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "tools.jsonl",
            &format!(
                "{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"function_call","name":"shell","arguments":"{\"command\":[\"/bin/zsh\",\"-lc\",\"cargo test\"]}","call_id":"c1"}"#,
                ),
                item(
                    "2026-01-01T00:00:02Z",
                    r#"{"type":"function_call_output","call_id":"c1","output":{"content":[{"type":"input_text","text":"boom"}],"success":false}}"#,
                ),
            ),
        );

        // Act
        let events = s.events();

        // Assert
        let Some(Event::Call(call)) = events.get(1) else {
            panic!("expected a call, got {:?}", events.get(1));
        };
        assert_eq!(call.id, "c1");
        assert_eq!(call.name, "shell");
        assert_eq!(call.key_arg, "/bin/zsh -lc cargo test");
        assert!(call.args_json.contains("\"command\""));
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
        assert_eq!(call_id, "c1");
        assert_eq!(output, "boom");
        assert!(is_error);
        assert_eq!(*timestamp, iso_to_ms("2026-01-01T00:00:02Z").unwrap());
        assert_eq!(kinds(&s), ["prompt", "call", "result"]);
        assert!(!s.matches("boom")); // tool results are not conversation
    }

    #[test]
    fn junk_arguments_survive_verbatim_and_plain_outputs_pass_through() {
        // Arrange: unparseable arguments and a plain-string output.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "junk-args.jsonl",
            &format!(
                "{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"function_call","name":"weird","arguments":"not json","call_id":"c2"}"#,
                ),
                item(
                    "2026-01-01T00:00:02Z",
                    r#"{"type":"function_call_output","call_id":"c2","output":"plain"}"#,
                ),
            ),
        );

        // Act
        let events = s.events();

        // Assert
        let Some(Event::Call(call)) = events.get(1) else {
            panic!("expected a call, got {:?}", events.get(1));
        };
        assert_eq!(call.key_arg, "not json");
        let Some(Event::ToolResult {
            output, is_error, ..
        }) = events.get(2)
        else {
            panic!("expected a result, got {:?}", events.get(2));
        };
        assert_eq!(output, "plain");
        assert!(!is_error);
        assert_eq!(s.metadata().prompts, 1);
        assert!(!s.matches("plain")); // tool results are not conversation
    }

    #[test]
    fn prompts_count_images_and_empty_messages_are_dropped() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "img.jsonl",
            &format!(
                "{}{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                item(
                    "2026-01-01T00:00:00Z",
                    r#"{"type":"message","role":"user","content":[{"type":"input_image"},{"type":"input_text","text":"look"},{"type":"input_image"}]}"#,
                ),
                user("2026-01-01T00:00:00Z", "   "), // whitespace-only: dropped
                assistant("2026-01-01T00:00:01Z", "plain reply"),
                assistant("2026-01-01T00:00:02Z", "   "), // whitespace-only text is dropped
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
        assert_eq!(s.metadata().prompts, 1);
    }

    #[test]
    fn injected_context_and_developer_messages_are_not_prompts_or_titles() {
        // Arrange: instructions and environment, then a real prompt.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "injected.jsonl",
            &format!(
                "{}{}{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user(
                    "2026-01-01T00:00:00Z",
                    "<user_instructions>\nAGENTS.md noise\n</user_instructions>",
                ),
                user(
                    "2026-01-01T00:00:00Z",
                    "<environment_context>\n  <cwd>/tmp</cwd>\n</environment_context>",
                ),
                item(
                    "2026-01-01T00:00:00Z",
                    r#"{"type":"message","role":"developer","content":[{"type":"input_text","text":"permissions noise"}]}"#,
                ),
                user("2026-01-01T00:00:01Z", "real question"),
                assistant("2026-01-01T00:00:02Z", "real answer"),
            ),
        );

        // Assert
        assert_eq!(s.title, "real question");
        assert_eq!(kinds(&s), ["prompt", "text"]);
        assert_eq!(s.metadata().prompts, 1);
        assert!(!s.matches("noise"));
        assert!(s.matches("real"));
    }

    #[test]
    fn token_snapshots_replace_instead_of_summing() {
        // Arrange: a null snapshot, then two cumulative ones.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "tokens.jsonl",
            &format!(
                "{}{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"payload\":{\"type\":\"token_count\",\"info\":null}}\n",
                "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:02Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":100,\"cached_input_tokens\":40,\"output_tokens\":20}}}}\n",
                "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:03Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":200,\"cached_input_tokens\":50,\"output_tokens\":30}}}}\n",
            ),
        );

        // Assert: the last snapshot wins.
        assert_eq!(
            s.metadata().tokens,
            Some(Tokens {
                input: 150,
                output: 30,
                cache_read: 50,
                cache_write: 0,
            })
        );
    }

    #[test]
    fn unknown_items_blocks_and_empty_summaries_are_ignored() {
        // Arrange: unknown item/block kinds, empty reasoning, empty reply,
        // a model-less turn and a token snapshot without usage.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "unknown.jsonl",
            &format!(
                "{}{}{}{}{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"custom_tool_call","name":"x"}"#,
                ),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"message","role":"assistant","content":[{"type":"input_file"}]}"#,
                ),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"reasoning","summary":[]}"#
                ),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"message","role":"assistant","content":[]}"#,
                ),
                "{\"type\":\"turn_context\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"payload\":{}}\n",
                "{\"type\":\"event_msg\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"payload\":{\"type\":\"token_count\",\"info\":{}}}\n",
            ),
        );

        // Assert: only the prompt survives; no models or tokens logged.
        // The block-only assistant message still counts as a reply.
        assert_eq!(kinds(&s), ["prompt"]);
        assert!(s.metadata().models.is_empty());
        assert_eq!(s.metadata().tokens, None);
        assert_eq!(s.metadata().replies, 1);
    }

    #[test]
    fn outputs_without_prose_fall_back_to_raw_json() {
        // Arrange: null, scalar and opaque-object outputs; success:true.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "outputs.jsonl",
            &format!(
                "{}{}{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"function_call_output","call_id":"c1","output":null}"#,
                ),
                item(
                    "2026-01-01T00:00:02Z",
                    r#"{"type":"function_call_output","call_id":"c2","output":42}"#,
                ),
                item(
                    "2026-01-01T00:00:03Z",
                    r#"{"type":"function_call_output","call_id":"c3","output":{"success":true}}"#,
                ),
                assistant("2026-01-01T00:00:04Z", "done"),
            ),
        );

        // Act
        let outputs: Vec<(&str, bool)> = s
            .events()
            .iter()
            .filter_map(|e| match e {
                Event::ToolResult {
                    output, is_error, ..
                } => Some((output.as_str(), *is_error)),
                _ => None,
            })
            .collect();

        // Assert
        assert_eq!(
            outputs,
            [("", false), ("42", false), ("{\"success\":true}", false)]
        );
    }

    #[test]
    fn key_argument_falls_back_past_empty_and_non_string_values() {
        // Arrange: empty cmd, argv of numbers, then a usable string.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "key-arg.jsonl",
            &format!(
                "{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"function_call","name":"x","arguments":"{\"cmd\":\"\",\"command\":[1,2],\"zzz\":\"fallback\"}","call_id":"c1"}"#,
                ),
                assistant("2026-01-01T00:00:02Z", "done"),
            ),
        );

        // Assert: preferred keys miss, the fallback finds the string.
        let Some(Event::Call(call)) = s.events().get(1) else {
            panic!("expected a call");
        };
        assert_eq!(call.key_arg, "fallback");
    }

    #[test]
    fn timestamp_falls_back_to_the_envelope_without_session_meta() {
        // Arrange: no header line; the envelope timestamps carry the date.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "no-meta.jsonl",
            &format!(
                "{}{}",
                user("2026-01-01T00:00:01Z", "hi"),
                assistant("2026-01-01T00:00:02Z", "hello"),
            ),
        );

        // Assert
        assert_eq!(s.timestamp, "2026-01-01T00:00:01Z");
        assert_eq!(s.cwd, "");
        assert_eq!(s.metadata().duration_ms, Some(1_000));
    }

    #[test]
    fn junk_lines_are_skipped_without_rejecting_the_session() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "junk.jsonl",
            &format!(
                "not json\n{}{}{}\n{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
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
        // No timestamped line at all.
        let no_ts = dir.write(
            "a.jsonl",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"hi\"}]}}\n",
        );
        // Timestamps but no real prompt (only injected/tool traffic).
        let no_prompt = dir.write(
            "b.jsonl",
            &format!(
                "{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "<environment_context>noise</environment_context>"),
                item(
                    "2026-01-01T00:00:01Z",
                    r#"{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"ls\"}","call_id":"c1"}"#,
                ),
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
    fn scan_walks_the_date_tree_newest_first_and_skips_junk() {
        // Arrange
        let dir = TempDir::new();
        dir.write(
            "2026/01/01/rollout-old.jsonl",
            &format!(
                "{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp/old"),
                user("2026-01-01T00:00:00Z", "hi"),
            ),
        );
        dir.write(
            "2026/02/01/rollout-new.jsonl",
            &format!(
                "{}{}",
                meta("2026-02-01T00:00:00Z", "/tmp/new"),
                user("2026-02-01T00:00:00Z", "hi"),
            ),
        );
        dir.write("2026/02/01/notes.txt", "ignored"); // wrong extension
        dir.write("2026/02/01/broken.jsonl", "not json\n");
        dir.write("loose-file", "ignored"); // not a rollout

        // Act
        let found = CodexStore.scan_at(dir.path());
        let missing_root = scan(Path::new("/nonexistent-rappel-root"));

        // Assert
        let stamps: Vec<&str> = found.iter().map(|s| s.timestamp.as_str()).collect();
        assert_eq!(stamps, ["2026-02-01T00:00:00Z", "2026-01-01T00:00:00Z"]);
        assert!(found.iter().all(|s| s.harness == Harness::Codex));
        assert!(missing_root.is_empty());
    }

    #[test]
    fn delete_removes_the_file_and_reports_missing_ones() {
        // Arrange
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "s.jsonl",
            &format!(
                "{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp"),
                user("2026-01-01T00:00:00Z", "hi"),
            ),
        );

        // Act
        let first = CodexStore.delete(&s);
        let second = CodexStore.delete(&s); // already gone

        // Assert
        assert_eq!(CodexStore.harness(), Harness::Codex);
        first.unwrap();
        assert!(!s.path.exists());
        assert!(second.is_err());
    }

    #[test]
    fn header_fields_come_from_the_first_session_meta() {
        // Arrange: a repeated header never moves the session.
        let dir = TempDir::new();
        let s = load_lines(
            &dir,
            "two-metas.jsonl",
            &format!(
                "{}{}{}{}",
                meta("2026-01-01T00:00:00Z", "/tmp/first"),
                user("2026-01-01T00:00:01Z", "hi"),
                meta("2026-02-01T00:00:00Z", "/tmp/second"),
                assistant("2026-02-01T00:00:01Z", "hello"),
            ),
        );

        // Assert
        assert_eq!(s.cwd, "/tmp/first");
        assert_eq!(s.timestamp, "2026-01-01T00:00:00Z");
    }

    #[test]
    fn codex_home_override_wins_over_home() {
        // Arrange
        let _lock = env_guard();
        let _home = EnvVar::set("HOME", "/home/me");
        let _codex = EnvVar::set("CODEX_HOME", "/custom/codex");

        // Act
        let dir = sessions_dir();

        // Assert
        assert_eq!(dir, Some(PathBuf::from("/custom/codex/sessions")));
    }

    #[test]
    fn home_is_the_default_and_nothing_means_no_store() {
        // Arrange: no override, HOME set.
        let _lock = env_guard();
        let _codex = EnvVar::unset("CODEX_HOME");
        let _home = EnvVar::set("HOME", "/home/me");

        // Act
        let from_home = sessions_dir();

        // Assert
        assert_eq!(from_home, Some(PathBuf::from("/home/me/.codex/sessions")));

        // Arrange: HOME unset too.
        let _home = EnvVar::unset("HOME");

        // Act
        let nowhere = sessions_dir();

        // Assert
        assert_eq!(nowhere, None);
    }
}
