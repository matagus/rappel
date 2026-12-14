//! Shared JSONL plumbing for the harness adapters: content normalization,
//! event post-processing, metadata accumulation, timestamp parsing and
//! directory scanning. Adapters keep only their format-specific parsing.

use std::fs;
use std::path::Path;

use serde::Deserialize;

use super::model::{Event, Metadata, PromptImage, Session, Tokens, first_line};

/// A block that carries prose the reader can show.
pub trait AsText {
    /// The prose of a text block, if this is one.
    fn as_text(&self) -> Option<&str>;
}

/// A block type that can wrap a plain-string content payload.
pub trait FromText: Sized {
    /// Wraps a plain-string content payload into one text block.
    fn from_text(text: String) -> Self;
}

/// Normalize string content to blocks so downstream only sees blocks.
#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
pub enum Content<B: FromText> {
    Blocks(Vec<B>),
    Text(#[serde(deserialize_with = "text_blocks")] Vec<B>),
    #[default]
    None,
}

/// Wraps a plain-string content payload into one text block.
fn text_blocks<'de, D, B>(d: D) -> Result<Vec<B>, D::Error>
where
    D: serde::Deserializer<'de>,
    B: FromText + Deserialize<'de>,
{
    String::deserialize(d).map(|text| vec![B::from_text(text)])
}

impl<B: FromText> Content<B> {
    /// The content blocks; absent content behaves like an empty list.
    pub fn blocks(&self) -> &[B] {
        match self {
            Content::Blocks(blocks) | Content::Text(blocks) => blocks,
            Content::None => &[],
        }
    }
}

/// Text blocks joined with blank lines, the model's prose-only view.
pub fn text_of<B: AsText>(blocks: &[B]) -> String {
    blocks
        .iter()
        .filter_map(B::as_text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Flags the last text of each turn as the final answer.
pub fn mark_final_answers(events: &mut [Event]) {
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

/// The argument worth a one-line preview: a preferred key, else any string.
pub fn key_argument(arguments: &serde_json::Value) -> String {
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

/// Decodes a base64 image payload; missing or invalid data yields empty
/// bytes, which the viewer renders as a placeholder instead of an image.
pub fn decode_image_data(data: &str) -> Vec<u8> {
    base64_decode(data).unwrap_or_default()
}

/// Standard-alphabet base64 decoder (with padding); `None` on any
/// non-alphabet byte or truncated tail. Session logs embed screenshots
/// as base64, so adapters decode them once at parse time.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn sextet(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let trimmed = input.trim_end_matches('=');
    let padding = input.len() - trimmed.len();
    // Padding only at the end, at most two chars, completing the quartet.
    if trimmed.contains('=')
        || padding > 2
        || (padding > 0 && !(trimmed.len() + padding).is_multiple_of(4))
        || trimmed.len() % 4 == 1
    {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() / 4 * 3);
    let chunks: Vec<&[u8]> = trimmed.as_bytes().chunks(4).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        if chunk.len() < 2 || (chunk.len() != 4 && i + 1 != chunks.len()) {
            return None;
        }
        let mut acc = 0u32;
        for &b in chunk.iter() {
            acc = (acc << 6) | sextet(b)?;
        }
        acc <<= 6 * (4 - chunk.len()) as u32;
        let bytes = acc.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

/// Builds one prompt image from its logged MIME type and base64 payload.
pub fn prompt_image(mime_type: &str, data: &str) -> PromptImage {
    PromptImage {
        mime_type: mime_type.to_string(),
        data: decode_image_data(data),
    }
}

/// Token usage as logged by any harness; field names differ, meaning
/// does not, so aliases fold them into one shape.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Usage {
    #[serde(default, alias = "input_tokens")]
    pub input: u64,
    #[serde(default, alias = "output_tokens")]
    pub output: u64,
    #[serde(
        default,
        rename = "cacheRead",
        alias = "cache_read_input_tokens",
        alias = "cached_input_tokens"
    )]
    pub cache_read: u64,
    #[serde(default, rename = "cacheWrite", alias = "cache_creation_input_tokens")]
    pub cache_write: u64,
    #[serde(default)]
    pub cost: Option<Cost>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Cost {
    #[serde(default)]
    pub total: f64,
}

/// Stream metadata; ISO and epoch-ms timestamps feed the same span.
#[derive(Default)]
pub struct MetaBuilder {
    pub meta: Metadata,
    first_ms: Option<i64>,
    last_ms: Option<i64>,
}

impl MetaBuilder {
    /// Folds one usage record into the running totals.
    pub fn add_usage(&mut self, usage: &Usage) {
        let tokens = self.meta.tokens.get_or_insert_with(Tokens::default);
        tokens.input += usage.input;
        tokens.output += usage.output;
        tokens.cache_read += usage.cache_read;
        tokens.cache_write += usage.cache_write;
        if let Some(cost) = &usage.cost {
            *self.meta.cost_usd.get_or_insert(0.0) += cost.total;
        }
    }

    pub fn note_iso(&mut self, timestamp: &str) {
        if let Some(ms) = iso_to_ms(timestamp) {
            self.note_ms(ms);
        }
    }

    pub fn note_ms(&mut self, ms: i64) {
        if ms <= 0 {
            return;
        }
        let first = self.first_ms.get_or_insert(ms);
        *first = (*first).min(ms);
        let last = self.last_ms.get_or_insert(ms);
        *last = (*last).max(ms);
    }

    /// The finished metadata, with the wall-clock span resolved.
    pub fn finish(mut self) -> Metadata {
        self.meta.duration_ms = match (self.first_ms, self.last_ms) {
            (Some(first), Some(last)) if last > first => Some(last - first),
            _ => None,
        };
        self.meta
    }
}

/// Best-effort ISO→epoch-ms; junk returns None, never rejects a session.
pub fn iso_to_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b.get(4) != Some(&b'-') || b.get(10) != Some(&b'T') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut millis = 0;
    if b.get(19) == Some(&b'.') {
        let frac: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if frac.is_empty() {
            return None;
        }
        let padded = format!("{:0<3}", &frac[..frac.len().min(3)]);
        millis = padded.parse::<i64>().ok()?;
    }
    // Days from civil (Howard Hinnant's algorithm), valid proleptic Gregorian.
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + minute) * 60_000 + sec * 1000 + millis)
}

/// Scans every project folder under `root`, newest sessions first.
pub fn scan(root: &Path, load: fn(&Path) -> Option<Session>) -> Vec<Session> {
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

    #[test]
    fn base64_payloads_decode_and_junk_yields_empty_bytes() {
        // Arrange & Act & Assert: padded and unpadded standard alphabet.
        assert_eq!(decode_image_data("aGk="), b"hi");
        assert_eq!(decode_image_data("aGk"), b"hi");
        assert_eq!(decode_image_data("aGVsbG8="), b"hello");
        assert_eq!(decode_image_data("+P8="), [0xf8, 0xff]);
        assert_eq!(decode_image_data(""), Vec::<u8>::new());
        // Invalid alphabet, truncated tails and whitespace never panic.
        for bad in ["!!!!", "a", "aGk==", "a Gk=", "aGk=extra"] {
            assert_eq!(decode_image_data(bad), Vec::<u8>::new(), "{bad}");
        }
    }

    #[test]
    fn prompt_images_keep_mime_and_renderability() {
        // Arrange & Act
        let good = prompt_image("image/png", "aGk=");
        let bad = prompt_image("image/png", "not base64!");

        // Assert
        assert_eq!(good.mime_type, "image/png");
        assert_eq!(good.data, b"hi");
        assert!(good.is_renderable());
        assert!(!bad.is_renderable());
    }

    #[test]
    fn iso_timestamps_parse_to_epoch_millis() {
        // Arrange & Act & Assert: known epochs and fractional seconds.
        assert_eq!(iso_to_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            iso_to_ms("2026-01-01T00:00:00.000Z"),
            Some(1_767_225_600_000)
        );
        assert_eq!(iso_to_ms("2026-01-01T00:00:00.5Z"), Some(1_767_225_600_500));
        assert_eq!(
            iso_to_ms("2026-11-07T13:25:04.926Z"),
            Some(1_794_057_904_926)
        );
        // Leap day and year boundary stay valid.
        assert_eq!(iso_to_ms("2024-02-29T12:00:00Z"), Some(1_709_208_000_000));
        // Junk never panics and never parses.
        for bad in [
            "",
            "t",
            "2026-01-01",
            "2026-13-01T00:00:00Z",
            "2026-01-32T00:00:00Z",
            "2026-01-01T00:00:00.Z",
            "not-a-timestamp-at-all",
        ] {
            assert_eq!(iso_to_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn usage_aliases_accept_every_harness_shape() {
        // Arrange & Act: Pi camelCase, Claude and Codex snake_case payloads.
        let pi: Usage = serde_json::from_str(
            r#"{"input":1,"output":2,"cacheRead":3,"cacheWrite":4,"cost":{"total":0.5}}"#,
        )
        .unwrap();
        let claude: Usage = serde_json::from_str(
            r#"{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":4}"#,
        )
        .unwrap();
        let codex: Usage =
            serde_json::from_str(r#"{"input_tokens":1,"output_tokens":2,"cached_input_tokens":3}"#)
                .unwrap();

        // Assert: same counters where logged, cost only where present.
        for usage in [&pi, &claude] {
            assert_eq!(
                (
                    usage.input,
                    usage.output,
                    usage.cache_read,
                    usage.cache_write
                ),
                (1, 2, 3, 4)
            );
        }
        assert_eq!((codex.input, codex.output, codex.cache_read), (1, 2, 3));
        assert_eq!(codex.cache_write, 0);
        assert_eq!(pi.cost.unwrap().total, 0.5);
        assert!(claude.cost.is_none());
        assert!(codex.cost.is_none());
    }
}
