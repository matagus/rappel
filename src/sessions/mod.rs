//! Sessions: a harness-agnostic model plus one adapter per harness.
//! The UI only sees `Session`/`Event`; each `SessionStore` knows where
//! its harness keeps sessions and how to parse them.

pub mod claude;
pub mod codex;
mod jsonl;
pub mod model;
pub mod pi;

pub use claude::ClaudeStore;
pub use codex::CodexStore;
pub use jsonl::decode_image_data;
pub use model::{Event, Metadata, ProjectSummary, PromptImage, Session, Tokens, ToolCall};
pub use model::{first_line, project_summaries, squeeze_line, tilde_path};
pub use pi::PiStore;

/// Which coding-agent harness a session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Pi,
    Claude,
    Codex,
}

impl Harness {
    /// Short label for badges and captions.
    pub fn label(self) -> &'static str {
        self.brand().0
    }

    /// CSS class carrying the harness's brand tint on badges.
    pub fn chip_class(self) -> &'static str {
        self.brand().1
    }

    /// Display name and chip class together, so new adapters grow one
    /// match instead of two.
    fn brand(self) -> (&'static str, &'static str) {
        match self {
            Self::Pi => ("Pi", "harness-pi"),
            Self::Claude => ("Claude Code", "harness-claude"),
            Self::Codex => ("Codex", "harness-codex"),
        }
    }
}

/// One harness's session store: discovery, loading and deletion.
/// Loading happens inside `scan`; sessions carry their parsed events.
pub trait SessionStore {
    /// Which harness this store reads.
    fn harness(&self) -> Harness;

    /// Every session in the store, newest first.
    fn scan(&self) -> Vec<Session>;

    /// Removes the session's file from disk.
    fn delete(&self, session: &Session) -> std::io::Result<()>;
}

/// All known stores, in sidebar order. New harnesses register here.
pub fn stores() -> Vec<Box<dyn SessionStore>> {
    vec![
        Box::new(PiStore),
        Box::new(ClaudeStore),
        Box::new(CodexStore),
    ]
}

/// Scans every store and merges the results, newest first; ties break
/// on path for stable ordering.
pub fn scan_all(stores: &[Box<dyn SessionStore>]) -> Vec<Session> {
    let mut all: Vec<Session> = stores.iter().flat_map(|s| s.scan()).collect();
    all.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| a.path.cmp(&b.path))
    });
    all
}

/// Deletes a session through the store of its harness.
pub fn delete(session: &Session) -> std::io::Result<()> {
    store_for(session.harness).delete(session)
}

/// The registered store for a harness; dispatch stays a lookup over
/// `stores()` so new adapters never grow this function.
fn store_for(harness: Harness) -> Box<dyn SessionStore> {
    stores()
        .into_iter()
        .find(|store| store.harness() == harness)
        .expect("every harness registers a store")
}

/// Shared assertions for the adapter tests.
#[cfg(test)]
pub mod test_helpers {
    use super::{Event, Session};

    /// Short label per event kind, for order assertions.
    pub fn kinds(s: &Session) -> Vec<&'static str> {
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
    pub fn finals(s: &Session) -> Vec<&str> {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{EnvVar, TempDir, env_guard};

    /// A store backed by an in-memory list, to test merging in isolation.
    struct FakeStore(Vec<Session>);

    impl SessionStore for FakeStore {
        fn harness(&self) -> Harness {
            Harness::Pi
        }
        fn scan(&self) -> Vec<Session> {
            self.0.clone()
        }
        fn delete(&self, _: &Session) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn fake(ts: &str, path: &str) -> Session {
        Session {
            harness: Harness::Pi,
            path: path.into(),
            cwd: "/tmp".into(),
            timestamp: ts.into(),
            title: "hi".into(),
            name: None,
            haystack: String::new(),
            events: Vec::new(),
            meta: Metadata::default(),
        }
    }

    #[test]
    fn harness_labels_name_each_store() {
        // Arrange & Act & Assert
        assert_eq!(Harness::Pi.label(), "Pi");
        assert_eq!(Harness::Claude.label(), "Claude Code");
        assert_eq!(Harness::Codex.label(), "Codex");
        assert_eq!(Harness::Pi.chip_class(), "harness-pi");
        assert_eq!(Harness::Claude.chip_class(), "harness-claude");
        assert_eq!(Harness::Codex.chip_class(), "harness-codex");
    }

    #[test]
    fn scan_all_merges_stores_newest_first() {
        // Arrange: two stores with interleaved timestamps.
        let stores: Vec<Box<dyn SessionStore>> = vec![
            Box::new(FakeStore(vec![
                fake("2026-01-01", "/a"),
                fake("2026-03-01", "/c"),
            ])),
            Box::new(FakeStore(vec![fake("2026-02-01", "/b")])),
        ];

        // Act
        let all = scan_all(&stores);

        // Assert
        let stamps: Vec<&str> = all.iter().map(|s| s.timestamp.as_str()).collect();
        assert_eq!(stamps, ["2026-03-01", "2026-02-01", "2026-01-01"]);
    }

    #[test]
    fn scan_all_breaks_timestamp_ties_on_path() {
        // Arrange: equal timestamps, unsorted paths.
        let stores: Vec<Box<dyn SessionStore>> =
            vec![Box::new(FakeStore(vec![fake("t", "/z"), fake("t", "/a")]))];

        // Act
        let all = scan_all(&stores);

        // Assert
        let paths: Vec<&str> = all.iter().map(|s| s.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/a", "/z"]);
    }

    #[test]
    fn pi_store_scans_the_configured_root_and_delete_dispatches() {
        // Arrange
        let _lock = env_guard();
        let dir = TempDir::new();
        let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path());
        let _claude = EnvVar::set("CLAUDE_CONFIG_DIR", dir.path().join("no-claude"));
        let _codex = EnvVar::set("CODEX_HOME", dir.path().join("no-codex"));
        std::fs::create_dir_all(dir.path().join("sessions/proj")).unwrap();
        std::fs::write(
            dir.path().join("sessions/proj/s.jsonl"),
            format!(
                "{}{}",
                crate::test_util::header("t", "/tmp"),
                crate::test_util::msg("user", "hi")
            ),
        )
        .unwrap();

        // Act
        let found = scan_all(&stores());

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].harness, Harness::Pi);
        delete(&found[0]).unwrap();
        assert!(scan_all(&stores()).is_empty());
    }

    #[test]
    fn claude_store_scans_the_configured_root_and_delete_dispatches() {
        // Arrange
        let _lock = env_guard();
        let dir = TempDir::new();
        let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path().join("no-pi"));
        let _claude = EnvVar::set("CLAUDE_CONFIG_DIR", dir.path());
        let _codex = EnvVar::set("CODEX_HOME", dir.path().join("no-codex"));
        std::fs::create_dir_all(dir.path().join("projects/-tmp-proj")).unwrap();
        std::fs::write(
            dir.path().join("projects/-tmp-proj/s.jsonl"),
            "{\"type\":\"user\",\"timestamp\":\"t\",\"cwd\":\"/tmp/proj\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();

        // Act
        let found = scan_all(&stores());

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].harness, Harness::Claude);
        delete(&found[0]).unwrap();
        assert!(scan_all(&stores()).is_empty());
    }

    #[test]
    fn codex_store_scans_the_configured_root_and_delete_dispatches() {
        // Arrange
        let _lock = env_guard();
        let dir = TempDir::new();
        let _agent = EnvVar::set("PI_CODING_AGENT_DIR", dir.path().join("no-pi"));
        let _claude = EnvVar::set("CLAUDE_CONFIG_DIR", dir.path().join("no-claude"));
        let _codex = EnvVar::set("CODEX_HOME", dir.path());
        std::fs::create_dir_all(dir.path().join("sessions/2026/01/01")).unwrap();
        std::fs::write(
            dir.path().join("sessions/2026/01/01/rollout-s.jsonl"),
            "{\"type\":\"session_meta\",\"timestamp\":\"t\",\"payload\":{\"cwd\":\"/tmp\",\"timestamp\":\"t\"}}\n{\"type\":\"response_item\",\"timestamp\":\"t\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"hi\"}]}}\n",
        )
        .unwrap();

        // Act
        let found = scan_all(&stores());

        // Assert
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].harness, Harness::Codex);
        delete(&found[0]).unwrap();
        assert!(scan_all(&stores()).is_empty());
    }
}
