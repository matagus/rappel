//! Group session events into display items (turns, tool runs, thinking).
//! The window renders these; grouping rules live here.
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::sessions::{self, Event, Metadata, PromptImage, ToolCall};

/// Which parts of a transcript the reader shows. Persisted by the app
/// (see the binary's `prefs`); the grouping rules consume them here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub prompts: bool,
    pub narration: bool,
    pub tools: bool,
    pub thinking: bool,
    /// Only show runs that contain a failed call.
    pub errors_only: bool,
    /// Tool names to hide entirely (empty = show every tool).
    pub hidden_tools: Vec<String>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            prompts: true,
            narration: true,
            tools: false,
            thinking: false,
            errors_only: false,
            hidden_tools: Vec::new(),
        }
    }
}

/// One tool call paired with its result (when the result exists).
/// Borrows from the session's events; cheap enough to copy.
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub call: &'a ToolCall,
    pub output: &'a str,
    pub is_error: bool,
    /// Whether a result has arrived (even an empty one).
    pub answered: bool,
    /// Wall time between call and result, when both carry timestamps.
    pub duration_ms: Option<i64>,
}

/// A stretch of consecutive tool activity between prose.
#[derive(Debug, Clone)]
pub struct Run<'a> {
    pub calls: Vec<Call<'a>>,
}

impl<'a> Run<'a> {
    /// How many calls ended in an error.
    pub fn failures(&self) -> usize {
        self.calls.iter().filter(|c| c.is_error).count()
    }

    /// Total measured wall time, if any call had a measurable duration.
    pub fn duration_ms(&self) -> Option<i64> {
        self.calls
            .iter()
            .filter_map(|c| c.duration_ms)
            .reduce(|a, b| a + b)
    }

    /// The same run without hidden calls. Cheap: `Call` borrows its
    /// arguments and output from the events.
    pub fn visible(&self, filters: &Filters) -> Option<Run<'a>> {
        let shown = Run {
            calls: self
                .calls
                .iter()
                .filter(|c| !filters.hidden_tools.contains(&c.call.name))
                .copied()
                .collect(),
        };
        if shown.calls.is_empty() || (filters.errors_only && shown.failures() == 0) {
            return None;
        }
        Some(shown)
    }

    /// The one-line fold label: "Ran 5 tools · 2 failed · 40s".
    pub fn summary(&self) -> String {
        let n = self.calls.len();
        let mut label = format!("Ran {n} tool{}", plural_s(n));
        let failures = self.failures();
        if failures > 0 {
            let _ = write!(label, " · {failures} failed");
        }
        if let Some(ms) = self.duration_ms() {
            let _ = write!(label, " · {}", human_ms(ms));
        }
        label
    }
}

/// One renderable piece of the transcript, in order. Every variant
/// borrows its text from the session's events, so grouping is a pass of
/// references and rendering never copies a prompt or tool output.
#[derive(Debug, Clone)]
pub enum Item<'a> {
    Prompt {
        text: &'a str,
        images: &'a [PromptImage],
    },
    Thinking {
        text: &'a str,
    },
    /// Assistant prose; `final_answer` texts always show, narration is filterable.
    Text {
        text: &'a str,
        final_answer: bool,
    },
    Run(Run<'a>),
}

/// Groups a session's events into display items.
pub fn items<'a>(events: &'a [Event]) -> Vec<Item<'a>> {
    let mut items: Vec<Item<'a>> = Vec::new();
    for event in events {
        match event {
            Event::Prompt { text, images } => items.push(Item::Prompt { text, images }),
            Event::Thinking { text } => items.push(Item::Thinking { text }),
            Event::Text { text, final_answer } => items.push(Item::Text {
                text,
                final_answer: *final_answer,
            }),
            Event::Call(call) => {
                let new_call = Call {
                    call,
                    output: "",
                    is_error: false,
                    answered: false,
                    duration_ms: None,
                };
                if let Some(Item::Run(run)) = items.last_mut() {
                    run.calls.push(new_call);
                } else {
                    items.push(Item::Run(Run {
                        calls: vec![new_call],
                    }));
                }
            }
            Event::ToolResult {
                call_id,
                output,
                is_error,
                timestamp,
            } => attach_result(&mut items, call_id, output, *is_error, *timestamp),
        }
    }
    items
}

/// Finds the call this result belongs to and fills in its outcome.
fn attach_result<'a>(
    items: &mut [Item<'a>],
    call_id: &str,
    output: &'a str,
    is_error: bool,
    timestamp: i64,
) {
    let mut fallback: Option<&mut Call> = None;
    let mut found: Option<&mut Call> = None;
    for item in items.iter_mut().rev() {
        let Item::Run(run) = item else { continue };
        for call in run.calls.iter_mut().rev() {
            if call.answered {
                continue;
            }
            if call.call.id == call_id && !call_id.is_empty() {
                found = Some(call);
                break;
            }
            // Keep overwriting: the last one seen is the oldest unanswered.
            fallback = Some(call);
        }
        if found.is_some() {
            break;
        }
    }
    if let Some(call) = found.or(fallback) {
        call.output = output;
        call.is_error = is_error;
        call.answered = true;
        if timestamp > 0 && call.call.timestamp > 0 && timestamp >= call.call.timestamp {
            call.duration_ms = Some(timestamp - call.call.timestamp);
        }
    }
}

/// The renderable form of an item under the filters: `None` when the
/// item stays hidden, otherwise the item itself (passed through) or,
/// for a run, a copy that drops the hidden calls. One pass decides
/// visibility and content, so callers never re-check the filters or
/// unwrap a second evaluation. Both outcomes borrow from the events,
/// not from the grouped items, so the result outlives the grouping.
pub fn visible<'a>(item: &Item<'a>, filters: &Filters) -> Option<Item<'a>> {
    match item {
        Item::Prompt { .. } => filters.prompts.then_some(item.clone()),
        Item::Thinking { .. } => filters.thinking.then_some(item.clone()),
        Item::Text { final_answer, .. } => {
            (*final_answer || filters.narration).then_some(item.clone())
        }
        Item::Run(run) => {
            if !filters.tools {
                return None;
            }
            run.visible(filters).map(Item::Run)
        }
    }
}

/// The prompt heading text, with an image count when attached.
pub fn prompt_label(text: &str, images: usize) -> String {
    let mut label = format!("You · {}", sessions::squeeze_line(text));
    if images > 0 {
        let _ = write!(label, " · {images} image{}", plural_s(images));
    }
    label
}

/// One call's fold label: name, key argument and duration when known.
pub fn call_label(call: &Call<'_>) -> String {
    let mut label = format!("⚙ {}", call.call.name);
    if !call.call.key_arg.is_empty() {
        let _ = write!(label, " · {}", call.call.key_arg);
    }
    if let Some(ms) = call.duration_ms {
        let _ = write!(label, " · {}", human_ms(ms));
    }
    label
}

/// Distinct tool names used in a session, sorted, for the filter popover.
pub fn tool_names(items: &[Item]) -> Vec<String> {
    distinct_sorted(
        items
            .iter()
            .filter_map(|i| match i {
                Item::Run(run) => Some(run),
                _ => None,
            })
            .flat_map(|run| run.calls.iter().map(|c| c.call.name.clone())),
    )
}

/// Sorted distinct values, for filter dropdowns.
fn distinct_sorted<T: Ord>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    values
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Long tool output shown inline before the reader asks for the rest.
pub const OUTPUT_PREVIEW_LINES: usize = 12;

/// The first lines of a tool's output and how many were held back.
pub fn output_preview(output: &str) -> (String, usize) {
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() <= OUTPUT_PREVIEW_LINES {
        return (output.to_string(), 0);
    }
    let hidden = lines.len() - OUTPUT_PREVIEW_LINES;
    (lines[..OUTPUT_PREVIEW_LINES].join("\n"), hidden)
}

pub fn human_ms(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1000;
    let (value, suffix, rest) = [
        (secs / 3600, "h", Some(((secs % 3600) / 60, "m"))),
        (secs / 60, "m", Some((secs % 60, "s"))),
        (secs, "s", None),
    ]
    .into_iter()
    .find(|(value, _, _)| *value > 0)
    .unwrap_or((secs, "s", None));
    let mut label = format!("{value}{suffix}");
    if let Some((rest, rest_suffix)) = rest {
        let _ = write!(label, " {rest:02}{rest_suffix}");
    }
    label
}

pub fn metadata_label(meta: &Metadata) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !meta.models.is_empty() {
        parts.push(meta.models.join(", "));
    }
    if let Some(ms) = meta.duration_ms {
        parts.push(human_ms(ms));
    }
    parts.push(format!(
        "{} prompt{} · {} {} · {} tool{}",
        meta.prompts,
        plural_s(meta.prompts),
        meta.replies,
        if meta.replies == 1 {
            "reply"
        } else {
            "replies"
        },
        meta.tool_calls,
        plural_s(meta.tool_calls),
    ));
    if let Some(tokens) = meta.tokens {
        let mut usage = format!("{} tokens", thousands(tokens.total()));
        if let Some(cost) = meta.cost_usd {
            let _ = write!(usage, " · ${cost:.2}");
        }
        parts.push(usage);
    }
    parts.join(" · ")
}

/// The English plural suffix for a count: "" at one, "s" otherwise.
fn plural_s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Digit groups separated by commas: 18594 → "18,594".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str, ts: i64) -> Event {
        Event::Call(ToolCall {
            id: id.into(),
            name: name.into(),
            key_arg: String::new(),
            args_json: String::new(),
            timestamp: ts,
        })
    }

    fn result(id: &str, output: &str, is_error: bool, ts: i64) -> Event {
        Event::ToolResult {
            call_id: id.into(),
            output: output.into(),
            is_error,
            timestamp: ts,
        }
    }

    /// `n` attached images with distinct one-byte payloads.
    fn images(n: usize) -> Vec<PromptImage> {
        (0..n)
            .map(|i| PromptImage {
                mime_type: "image/png".into(),
                data: vec![i as u8],
            })
            .collect()
    }

    /// Groups events that form a single run and returns it by value.
    fn one_run(events: &[Event]) -> Run<'_> {
        let mut grouped = items(events);
        assert_eq!(grouped.len(), 1, "expected exactly one run: {grouped:?}");
        let Item::Run(run) = grouped.remove(0) else {
            panic!("expected a run")
        };
        run
    }

    #[test]
    fn consecutive_calls_fold_into_one_run_until_prose_breaks_it() {
        // Arrange
        let events = [
            call("a", "read", 0),
            result("a", "file", false, 0),
            call("b", "bash", 0),
            result("b", "ok", false, 0),
            Event::Text {
                text: "done".into(),
                final_answer: true,
            },
            call("c", "edit", 0),
        ];

        // Act
        let items = items(&events);

        // Assert
        assert!(matches!(&items[0], Item::Run(r) if r.calls.len() == 2));
        assert!(matches!(&items[1], Item::Text { .. }));
        assert!(matches!(&items[2], Item::Run(r) if r.calls.len() == 1));
    }

    #[test]
    fn results_pair_by_id_and_measure_duration() {
        // Arrange
        let events = [
            call("a", "bash", 100),
            call("b", "read", 200),
            result("b", "text", false, 900),
            result("a", "boom", true, 500),
        ];

        // Act
        let run = one_run(&events);

        // Assert
        assert_eq!(run.calls[0].output, "boom");
        assert!(run.calls[0].is_error);
        assert_eq!(run.calls[0].duration_ms, Some(400));
        assert_eq!(run.calls[1].duration_ms, Some(700));
        assert_eq!(run.summary(), "Ran 2 tools · 1 failed · 1s");
    }

    #[test]
    fn missing_ids_fall_back_to_the_oldest_unanswered_call() {
        // Arrange
        let events = [
            call("", "bash", 0),
            call("", "read", 0),
            result("", "first", false, 0),
        ];

        // Act
        let run = one_run(&events);

        // Assert
        assert_eq!(run.calls[0].output, "first");
        assert!(run.calls[1].output.is_empty());
    }

    #[test]
    fn summaries_count_failures_and_skip_unknown_durations() {
        // Arrange
        let events = [call("a", "bash", 0), result("a", "x", true, 0)];

        // Act
        let summary = one_run(&events).summary();

        // Assert
        assert_eq!(summary, "Ran 1 tool · 1 failed");
    }

    #[test]
    fn tool_names_are_distinct_and_sorted() {
        // Arrange
        let events = [
            call("a", "read", 0),
            call("b", "bash", 0),
            call("c", "read", 0),
            Event::Text {
                text: "prose between runs".into(),
                final_answer: false,
            },
            call("d", "edit", 0),
        ];

        // Act
        let names = tool_names(&items(&events));

        // Assert
        assert_eq!(names, ["bash", "edit", "read"]);
    }

    #[test]
    fn long_output_is_previewed_with_a_hidden_line_count() {
        // Arrange
        let long = (1..=30)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");

        // Act
        let (preview, hidden) = output_preview(&long);
        let (whole, whole_hidden) = output_preview("short");

        // Assert
        assert_eq!(hidden, 30 - OUTPUT_PREVIEW_LINES);
        assert!(preview.starts_with("line 1\n"));
        assert!(preview.ends_with("line 12"));
        assert_eq!((whole.as_str(), whole_hidden), ("short", 0));
    }

    #[test]
    fn durations_read_like_a_stopwatch() {
        // Arrange: (milliseconds, expected label) pairs.
        let cases = [
            (0, "0ms"),
            (800, "800ms"),
            (999, "999ms"),
            (1_000, "1s"),
            (12_000, "12s"),
            (59_999, "59s"),
            (60_000, "1m 00s"),
            (125_000, "2m 05s"),
            (3_599_999, "59m 59s"),
            (3_600_000, "1h 00m"),
            (5_025_000, "1h 23m"),
            (90_000_000, "25h 00m"),
        ];

        for (ms, expected) in cases {
            // Act
            let label = human_ms(ms);

            // Assert
            assert_eq!(label, expected, "{ms}");
        }
    }

    #[test]
    fn empty_events_and_orphan_results_produce_nothing() {
        // Arrange: a result with no call anywhere is silently dropped.
        let orphan = [result("ghost", "out", false, 5)];

        // Act
        let empty = items(&[]);
        let orphans = items(&orphan);
        let names = tool_names(&[]);

        // Assert
        assert!(empty.is_empty());
        assert!(orphans.is_empty());
        assert!(names.is_empty());
    }

    #[test]
    fn prompts_thinking_and_text_pass_through_unchanged() {
        // Arrange
        let events = [
            Event::Prompt {
                text: "hi".into(),
                images: images(2),
            },
            Event::Thinking { text: "hmm".into() },
            Event::Text {
                text: "answer".into(),
                final_answer: true,
            },
        ];

        // Act
        let grouped = items(&events);
        // Thinking breaks a run just like prose does.
        let split_events = [
            call("a", "bash", 0),
            events[1].clone(),
            call("b", "read", 0),
        ];
        let split = items(&split_events);

        // Assert
        assert!(
            matches!(&grouped[0], Item::Prompt { text, images } if *text == "hi" && images.len() == 2)
        );
        assert!(matches!(&grouped[1], Item::Thinking { text } if *text == "hmm"));
        assert!(matches!(
            &grouped[2],
            Item::Text {
                final_answer: true,
                ..
            }
        ));
        assert_eq!(split.len(), 3);
    }

    #[test]
    fn results_attach_across_runs_and_never_reattach() {
        // Arrange
        let events = [
            call("a", "bash", 0),
            Event::Text {
                text: "pause".into(),
                final_answer: false,
            },
            call("b", "read", 0),
            result("a", "late", false, 0), // matches into the earlier run
            result("a", "dup", true, 0),   // already answered: falls to b
        ];

        // Act
        let items = items(&events);

        // Assert
        let (Item::Run(first), Item::Text { .. }, Item::Run(second)) =
            (&items[0], &items[1], &items[2])
        else {
            panic!("expected runs around the pause, got {items:?}")
        };
        assert_eq!(first.calls[0].output, "late");
        assert!(!first.calls[0].is_error);
        assert_eq!(second.calls[0].output, "dup");
        assert!(second.calls[0].is_error);
    }

    #[test]
    fn durations_need_positive_ordered_timestamps() {
        // Arrange: (call ts, result ts, expected duration) triples.
        let cases = [
            (100, 500, Some(400)),
            (100, 100, Some(0)), // same instant is measurable
            (0, 500, None),      // call has no timestamp
            (100, 0, None),      // result has no timestamp
            (500, 100, None),    // clock went backwards
        ];

        for (call_ts, result_ts, expected) in cases {
            // Act
            let events = [
                call("a", "bash", call_ts),
                result("a", "x", false, result_ts),
            ];
            let run = one_run(&events);

            // Assert
            assert_eq!(run.calls[0].duration_ms, expected, "{call_ts}→{result_ts}");
        }
    }

    #[test]
    fn run_duration_sums_only_measured_calls() {
        // Arrange & Act: one measured, one unmeasured call; the total
        // counts just the measured one.
        let events = [
            call("a", "bash", 10),
            call("b", "read", 0),
            result("a", "x", false, 40),
            result("b", "y", false, 90),
        ];
        let run = one_run(&events);
        // No measurements at all: no duration in the summary.
        let events = [call("c", "bash", 0)];
        let unmeasured = one_run(&events);

        // Assert
        assert_eq!(run.duration_ms(), Some(30));
        assert_eq!(unmeasured.duration_ms(), None);
        assert_eq!(unmeasured.summary(), "Ran 1 tool");
        assert_eq!(unmeasured.failures(), 0);
    }

    #[test]
    fn chips_gate_prompts_thinking_and_narration_but_not_final_answers() {
        // Arrange
        let filters = Filters {
            prompts: false,
            thinking: false,
            narration: false,
            ..Filters::default()
        };
        let prompt = Item::Prompt {
            text: "hi",
            images: &[],
        };
        let thinking = Item::Thinking { text: "hmm" };
        let narration = Item::Text {
            text: "working",
            final_answer: false,
        };
        let answer = Item::Text {
            text: "done",
            final_answer: true,
        };

        // Act & Assert
        assert!(visible(&prompt, &filters).is_none());
        assert!(visible(&thinking, &filters).is_none());
        assert!(visible(&narration, &filters).is_none());
        assert!(visible(&answer, &filters).is_some());
        assert!(visible(&prompt, &Filters::default()).is_some());
        assert!(visible(&narration, &Filters::default()).is_some());
        assert!(visible(&thinking, &Filters::default()).is_none());
    }

    #[test]
    fn runs_hide_with_the_tools_chip_hidden_tools_and_errors_only() {
        // Arrange
        let events = [
            call("a", "bash", 0),
            result("a", "ok", false, 0),
            call("b", "read", 0),
            result("b", "boom", true, 0),
        ];
        let run = one_run(&events);
        let tools_off = Filters {
            tools: false,
            ..Filters::default()
        };
        let hide_bash = Filters {
            tools: true,
            hidden_tools: vec!["bash".into()],
            ..Filters::default()
        };
        let hide_all = Filters {
            tools: true,
            hidden_tools: vec!["bash".into(), "read".into()],
            ..Filters::default()
        };
        let errors_only = Filters {
            tools: true,
            errors_only: true,
            ..Filters::default()
        };

        // Act
        let shown = run.visible(&hide_bash).expect("read call survives");

        // Assert
        assert!(visible(&Item::Run(run.clone()), &tools_off).is_none());
        assert_eq!(shown.calls.len(), 1);
        assert_eq!(shown.calls[0].call.name, "read");
        // The item-level pass hands back the filtered run, ready to render.
        assert!(matches!(
            visible(&Item::Run(run.clone()), &hide_bash),
            Some(Item::Run(r)) if r.calls.len() == 1
        ));
        assert!(run.visible(&hide_all).is_none());
        assert!(run.visible(&errors_only).is_some());
        let events = [call("c", "bash", 0), result("c", "ok", false, 0)];
        let clean = one_run(&events);
        assert!(clean.visible(&errors_only).is_none());
    }

    #[test]
    fn prompt_labels_count_images_and_squeeze_the_text() {
        // Arrange & Act
        let plain = prompt_label("\nhello   world\nmore", 0);
        let one = prompt_label("hi", 1);
        let many = prompt_label("hi", 3);

        // Assert
        assert_eq!(plain, "You · hello   world");
        assert_eq!(one, "You · hi · 1 image");
        assert_eq!(many, "You · hi · 3 images");
    }

    #[test]
    fn call_labels_join_name_key_arg_and_duration() {
        // Arrange
        let events = [call("a", "bash", 0)];
        let mut bare = one_run(&events).calls.remove(0);

        // Act: `call` borrows the event, so vary a detached copy instead.
        let tool = ToolCall {
            key_arg: "ls -la".into(),
            ..bare.call.clone()
        };
        let bare_label = call_label(&bare);
        bare.call = &tool;
        let with_arg = call_label(&bare);
        bare.duration_ms = Some(1_200);
        let full = call_label(&bare);

        // Assert
        assert_eq!(bare_label, "⚙ bash");
        assert_eq!(with_arg, "⚙ bash · ls -la");
        assert_eq!(full, "⚙ bash · ls -la · 1s");
    }

    #[test]
    fn metadata_label_joins_models_duration_counts_and_tokens() {
        // Arrange
        let meta = Metadata {
            models: vec!["claude-opus-4-6".into(), "gpt-5.2".into()],
            prompts: 2,
            replies: 5,
            tool_calls: 12,
            duration_ms: Some(125_000),
            tokens: Some(crate::sessions::Tokens {
                input: 18_470,
                output: 124,
                cache_read: 1_000,
                cache_write: 0,
            }),
            cost_usd: Some(0.4567),
        };
        // Act
        let label = metadata_label(&meta);
        // Assert
        assert_eq!(
            label,
            "claude-opus-4-6, gpt-5.2 · 2m 05s · 2 prompts · 5 replies · 12 tools · 19,594 tokens · $0.46"
        );
    }
    #[test]
    fn metadata_label_omits_unknown_parts_and_reads_singular() {
        // Arrange: no models, no duration, no usage logged.
        let meta = Metadata {
            prompts: 1,
            replies: 1,
            tool_calls: 1,
            ..Metadata::default()
        };
        // Act
        let label = metadata_label(&meta);
        // Assert
        assert_eq!(label, "1 prompt · 1 reply · 1 tool");
    }
    #[test]
    fn metadata_label_shows_tokens_without_cost_when_unpriced() {
        // Arrange: usage logged but the model has no price (cost absent).
        let meta = Metadata {
            tokens: Some(crate::sessions::Tokens {
                input: 999,
                output: 1,
                ..Default::default()
            }),
            ..Metadata::default()
        };
        // Act
        let label = metadata_label(&meta);
        // Assert
        assert_eq!(label, "0 prompts · 0 replies · 0 tools · 1,000 tokens");
    }
    #[test]
    fn preview_boundary_is_exactly_the_preview_length() {
        // Arrange
        let exact = (1..=OUTPUT_PREVIEW_LINES)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let over = format!("{exact}\none more");

        // Act
        let at_limit = output_preview(&exact);
        let past_limit = output_preview(&over);
        let empty = output_preview("");

        // Assert
        assert_eq!(at_limit, (exact.clone(), 0));
        assert_eq!(past_limit, (exact, 1));
        assert_eq!(empty, (String::new(), 0));
    }
}
