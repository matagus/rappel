//! File edits as unified diffs: turns an edit/write/apply_patch tool
//! call's arguments into per-file diff lines the reader can render.
//! Pure data in → data out, no GTK, so every harness shape is testable
//! without a display.
//!
//! Supported shapes:
//! - Pi `edit {path, edits:[{oldText,newText}]}` and `write {path,content}`
//! - Claude `Edit {file_path,old_string,new_string}`,
//!   `MultiEdit {file_path,edits:[{old_string,new_string}]}`,
//!   `Write {file_path,content}`
//! - Codex `apply_patch {patch:"*** Begin Patch … *** End Patch"}`

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

/// What a diff line does, for tinting and the +/− marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Context,
    Added,
    Removed,
}

/// One rendered diff line: its kind and the text without the marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// How the file changed, for the fold's verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Edited,
    Created,
    Deleted,
}

/// One file's unified diff plus its add/remove counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub kind: ChangeKind,
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
}

impl FileDiff {
    fn new(path: String, kind: ChangeKind, lines: Vec<DiffLine>) -> Self {
        let added = lines.iter().filter(|l| l.kind == DiffKind::Added).count();
        let removed = lines.iter().filter(|l| l.kind == DiffKind::Removed).count();
        Self {
            path,
            kind,
            lines,
            added,
            removed,
        }
    }
}

/// The diffs a tool call describes, empty when it is not a file edit or
/// its arguments cannot be understood. One entry per touched file, so a
/// Codex patch spanning several files yields several diffs.
pub fn file_diffs(name: &str, args_json: &str) -> Vec<FileDiff> {
    let args: Value = match serde_json::from_str(args_json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    match name.to_ascii_lowercase().as_str() {
        "edit" | "multiedit" => snippet_edits(&args),
        "write" => write_file(&args),
        "apply_patch" => apply_patch(&args),
        _ => Vec::new(),
    }
}

/// The file path argument, across Pi (`path`) and Claude (`file_path`).
pub fn path_of(args: &Value) -> String {
    for key in ["path", "file_path"] {
        if let Some(p) = args.get(key).and_then(Value::as_str) {
            return p.to_string();
        }
    }
    String::new()
}

/// Edit/MultiEdit: one or more old→new replacements on a single file.
fn snippet_edits(args: &Value) -> Vec<FileDiff> {
    let path = path_of(args);
    let mut lines: Vec<DiffLine> = Vec::new();
    // MultiEdit carries an `edits` array; Edit a single old/new pair.
    let pairs: Vec<(String, String)> = match args.get("edits").and_then(Value::as_array) {
        Some(edits) => edits.iter().filter_map(old_new_pair).collect(),
        None => old_new_pair(args).into_iter().collect(),
    };
    for (i, (old, new)) in pairs.iter().enumerate() {
        if old == new {
            continue;
        }
        if i > 0 && !lines.is_empty() {
            lines.push(DiffLine {
                kind: DiffKind::Context,
                text: String::new(),
            });
        }
        lines.extend(snippet_diff(old, new));
    }
    if lines.is_empty() {
        return Vec::new();
    }
    vec![FileDiff::new(path, ChangeKind::Edited, lines)]
}

/// One `{oldText|old_string, newText|new_string}` replacement pair.
fn old_new_pair(obj: &Value) -> Option<(String, String)> {
    let old = obj
        .get("oldText")
        .or_else(|| obj.get("old_string"))
        .and_then(Value::as_str)?;
    let new = obj
        .get("newText")
        .or_else(|| obj.get("new_string"))
        .and_then(Value::as_str)?;
    Some((old.to_string(), new.to_string()))
}

/// A line-level unified diff between two snippets, context included.
fn snippet_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old, new);
    diff.iter_all_changes()
        .map(|change| {
            let kind = match change.tag() {
                ChangeTag::Equal => DiffKind::Context,
                ChangeTag::Delete => DiffKind::Removed,
                ChangeTag::Insert => DiffKind::Added,
            };
            DiffLine {
                kind,
                text: trim_eol(change.value()).to_string(),
            }
        })
        .collect()
}

/// Write: a whole new file, every line added.
fn write_file(args: &Value) -> Vec<FileDiff> {
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return Vec::new();
    };
    let path = path_of(args);
    let lines = content
        .lines()
        .map(|l| DiffLine {
            kind: DiffKind::Added,
            text: l.to_string(),
        })
        .collect();
    vec![FileDiff::new(path, ChangeKind::Created, lines)]
}

/// Codex apply_patch: parse the `*** …` patch envelope into per-file diffs.
fn apply_patch(args: &Value) -> Vec<FileDiff> {
    let patch = args
        .get("patch")
        .or_else(|| args.get("input"))
        .and_then(Value::as_str)
        .or_else(|| args.as_str())
        .unwrap_or_default();
    let mut out: Vec<FileDiff> = Vec::new();
    let mut current: Option<(String, ChangeKind, Vec<DiffLine>)> = None;
    for raw in patch.lines() {
        if let Some(path) = raw.strip_prefix("*** Add File: ") {
            flush(&mut out, &mut current);
            current = Some((path.trim().to_string(), ChangeKind::Created, Vec::new()));
        } else if let Some(path) = raw.strip_prefix("*** Delete File: ") {
            flush(&mut out, &mut current);
            current = Some((path.trim().to_string(), ChangeKind::Deleted, Vec::new()));
        } else if let Some(path) = raw.strip_prefix("*** Update File: ") {
            flush(&mut out, &mut current);
            current = Some((path.trim().to_string(), ChangeKind::Edited, Vec::new()));
        } else if let Some(path) = raw.strip_prefix("*** Move to: ") {
            if let Some((p, _, _)) = current.as_mut() {
                *p = path.trim().to_string();
            }
        } else if raw.starts_with("*** End Patch") {
            flush(&mut out, &mut current);
        } else if let Some((_, _, lines)) = current.as_mut() {
            lines.push(patch_line(raw));
        }
    }
    flush(&mut out, &mut current);
    out
}

/// One body line of a Codex patch: a leading +/−/space marks its kind.
fn patch_line(raw: &str) -> DiffLine {
    let (kind, text) = match raw.as_bytes().first() {
        Some(b'+') => (DiffKind::Added, &raw[1..]),
        Some(b'-') => (DiffKind::Removed, &raw[1..]),
        Some(b' ') => (DiffKind::Context, &raw[1..]),
        _ => (DiffKind::Context, raw),
    };
    DiffLine {
        kind,
        text: text.to_string(),
    }
}

/// Pushes the in-progress file (if any) onto the output and resets it.
fn flush(out: &mut Vec<FileDiff>, current: &mut Option<(String, ChangeKind, Vec<DiffLine>)>) {
    if let Some((path, kind, lines)) = current.take() {
        out.push(FileDiff::new(path, kind, lines));
    }
}

/// Drops a single trailing newline (and CR) so lines render cleanly.
fn trim_eol(s: &str) -> &str {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(d: &FileDiff) -> Vec<DiffKind> {
        d.lines.iter().map(|l| l.kind).collect()
    }

    #[test]
    fn non_edit_tools_yield_no_diffs() {
        assert!(file_diffs("bash", r#"{"command":"ls"}"#).is_empty());
        assert!(file_diffs("read", r#"{"path":"x"}"#).is_empty());
        assert!(file_diffs("edit", "not json").is_empty());
    }

    #[test]
    fn pi_edit_single_replacement_counts_and_kinds() {
        let args =
            r#"{"path":"src/a.rs","edits":[{"oldText":"let x = 1;","newText":"let x = 2;"}]}"#;
        let diffs = file_diffs("edit", args);
        assert_eq!(diffs.len(), 1);
        let d = &diffs[0];
        assert_eq!(d.path, "src/a.rs");
        assert_eq!(d.kind, ChangeKind::Edited);
        assert_eq!((d.added, d.removed), (1, 1));
        assert_eq!(kinds(d), vec![DiffKind::Removed, DiffKind::Added]);
        assert_eq!(d.lines[0].text, "let x = 1;");
        assert_eq!(d.lines[1].text, "let x = 2;");
    }

    #[test]
    fn pi_multi_edit_keeps_context_and_separates_hunks() {
        let args = r#"{"path":"f","edits":[
            {"oldText":"a\nb\nc","newText":"a\nB\nc"},
            {"oldText":"x","newText":"y"}]}"#;
        let d = &file_diffs("edit", args)[0];
        // First hunk keeps surrounding context lines.
        assert_eq!(
            kinds(d)[..3],
            vec![DiffKind::Context, DiffKind::Removed, DiffKind::Added]
        );
        assert_eq!(d.lines[0].text, "a");
        assert_eq!(d.added, 2);
        assert_eq!(d.removed, 2);
        // A blank context line separates the two hunks.
        assert!(
            d.lines
                .iter()
                .any(|l| l.kind == DiffKind::Context && l.text.is_empty())
        );
    }

    #[test]
    fn claude_edit_uses_file_path_and_old_new_string() {
        let args =
            r#"{"file_path":"/p/f.py","old_string":"old","new_string":"new","replace_all":false}"#;
        let d = &file_diffs("Edit", args)[0];
        assert_eq!(d.path, "/p/f.py");
        assert_eq!((d.added, d.removed), (1, 1));
    }

    #[test]
    fn claude_multiedit_reads_edits_array() {
        let args = r#"{"file_path":"f","edits":[{"old_string":"a","new_string":"b"},{"old_string":"c","new_string":"d"}]}"#;
        let d = &file_diffs("MultiEdit", args)[0];
        assert_eq!((d.added, d.removed), (2, 2));
    }

    #[test]
    fn write_marks_every_line_added() {
        let args = r#"{"path":"new.txt","content":"line1\nline2\n"}"#;
        let d = &file_diffs("write", args)[0];
        assert_eq!(d.kind, ChangeKind::Created);
        assert_eq!(d.added, 2);
        assert_eq!(d.removed, 0);
        assert_eq!(kinds(d), vec![DiffKind::Added, DiffKind::Added]);
    }

    #[test]
    fn claude_write_uses_file_path() {
        let d = &file_diffs("Write", r#"{"file_path":"f","content":"x"}"#)[0];
        assert_eq!(d.path, "f");
        assert_eq!(d.added, 1);
    }

    #[test]
    fn codex_apply_patch_update_parses_hunks() {
        let patch = "*** Begin Patch\n*** Update File: README.md\n@@ -1,3 +1,3 @@\n # Title\n\n-old line\n+new line\n*** End Patch";
        let args = serde_json::json!({ "patch": patch }).to_string();
        let diffs = file_diffs("apply_patch", &args);
        assert_eq!(diffs.len(), 1);
        let d = &diffs[0];
        assert_eq!(d.path, "README.md");
        assert_eq!(d.kind, ChangeKind::Edited);
        assert_eq!((d.added, d.removed), (1, 1));
        // The @@ header and the blank context line survive as context.
        assert!(d.lines.iter().any(|l| l.text.starts_with("@@")));
        assert!(
            d.lines
                .iter()
                .any(|l| l.kind == DiffKind::Added && l.text == "new line")
        );
        assert!(
            d.lines
                .iter()
                .any(|l| l.kind == DiffKind::Removed && l.text == "old line")
        );
    }

    #[test]
    fn codex_apply_patch_add_and_delete_files() {
        let patch = "*** Begin Patch\n*** Add File: a.txt\n+hello\n+world\n*** Delete File: b.txt\n*** End Patch";
        let args = serde_json::json!({ "patch": patch }).to_string();
        let diffs = file_diffs("apply_patch", &args);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].kind, ChangeKind::Created);
        assert_eq!(diffs[0].added, 2);
        assert_eq!(diffs[1].kind, ChangeKind::Deleted);
        assert_eq!(diffs[1].path, "b.txt");
    }

    #[test]
    fn codex_apply_patch_move_renames_the_file() {
        let patch = "*** Begin Patch\n*** Update File: old.rs\n*** Move to: new.rs\n@@\n-a\n+b\n*** End Patch";
        let args = serde_json::json!({ "patch": patch }).to_string();
        let d = &file_diffs("apply_patch", &args)[0];
        assert_eq!(d.path, "new.rs");
    }

    #[test]
    fn codex_apply_patch_accepts_input_key_and_bare_string() {
        let patch = "*** Begin Patch\n*** Add File: f\n+x\n*** End Patch";
        let keyed = serde_json::json!({ "input": patch }).to_string();
        assert_eq!(file_diffs("apply_patch", &keyed)[0].added, 1);
        let bare = serde_json::Value::String(patch.to_string()).to_string();
        assert_eq!(file_diffs("apply_patch", &bare)[0].added, 1);
    }

    #[test]
    fn identical_edit_yields_no_diff() {
        let args = r#"{"path":"f","edits":[{"oldText":"same","newText":"same"}]}"#;
        assert!(file_diffs("edit", args).is_empty());
    }
}
