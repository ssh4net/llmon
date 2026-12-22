//! Grok CLI session history. A session is a directory
//! `sessions/<url-encoded cwd>/<session id>/`: `summary.json` has its title,
//! folder, times, and model, `chat_history.jsonl` the messages, and
//! `updates.jsonl` (the file the session is known by, as in the usage scan) the
//! tokens. Subagents are sessions of their own in the same folder; the parent
//! lists them in `subagents/<child id>/`, and they are attached to it.
//!
//! Field notes are in `docs/sources.md`. The files are only read: Grok prunes
//! old sessions and rewrites credentials when it starts, so llmon never runs it.

use crate::harness::Harness;
use crate::read::scan::{
    parse_rfc3339_to_epoch_ms, session_start_fields, truncate_single_line, SessionDetail,
    SessionSummary, MAX_TITLE_CHARS, MAX_TURN_PREVIEW_CHARS, UNRESOLVED_SESSION_OWNER,
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

/// Largest `summary.json` that is read.
const MAX_SUMMARY_BYTES: u64 = 1024 * 1024;
/// Chat lines longer than this (a huge tool result) are skipped.
const MAX_CHAT_LINE_BYTES: usize = 4 * 1024 * 1024;
const SUBAGENTS_DIR: &str = "subagents";
const SUMMARY_FILE: &str = "summary.json";
const CHAT_FILE: &str = "chat_history.jsonl";

/// A string that can be a session id or a directory name: plain characters,
/// not empty, not long.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn read_json(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SUMMARY_BYTES {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_SUMMARY_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    serde_json::from_str(&text).ok()
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

/// Session id of the directory a `updates.jsonl` is in.
fn session_dir_name(path: &Path) -> Option<&str> {
    path.parent()?.file_name()?.to_str()
}

/// Splits the sessions into top-level ones and subagent sessions, keyed by the
/// id of the session that started them. A parent lists its children as
/// directories of `subagents/`; a child of a child is attached to the session
/// at the top of the chain.
pub(crate) fn split_subagent_files(
    candidates: Vec<PathBuf>,
) -> (Vec<PathBuf>, BTreeMap<String, Vec<PathBuf>>) {
    let mut parent_of: HashMap<String, String> = HashMap::new();
    for path in &candidates {
        let (Some(dir), Some(id)) = (path.parent(), session_dir_name(path)) else {
            continue;
        };
        let Ok(children) = std::fs::read_dir(dir.join(SUBAGENTS_DIR)) else {
            continue;
        };
        for child in children.flatten() {
            if let Some(child_id) = child.file_name().to_str().filter(|name| plain_name(name)) {
                parent_of.insert(child_id.to_string(), id.to_string());
            }
        }
    }
    crate::read::scan::split_by_parent(candidates, &parent_of, |path| {
        session_dir_name(path).map(ToOwned::to_owned)
    })
}

/// The list metadata of a session.
pub(crate) fn scan_session_summary(path: &Path) -> Result<SessionSummary> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no directory", path.display()))?;
    let summary = read_json(&dir.join(SUMMARY_FILE)).unwrap_or(Value::Null);
    let session_id = summary
        .get("info")
        .and_then(|info| text_field(info, "id"))
        .filter(|id| plain_name(id))
        .or_else(|| session_dir_name(path).map(ToOwned::to_owned))
        .unwrap_or_else(|| path.display().to_string());
    let cwd = crate::providers::grok::usage::resolve_session_cwd(path)
        .unwrap_or_else(|| UNRESOLVED_SESSION_OWNER.to_string());
    let title = text_field(&summary, "generated_title")
        .or_else(|| text_field(&summary, "session_summary"))
        .map(|title| truncate_single_line(&title, MAX_TITLE_CHARS))
        .unwrap_or_else(|| format!("Session {session_id}"));
    let started_raw = text_field(&summary, "created_at");
    let started_ms = started_raw
        .as_deref()
        .and_then(parse_rfc3339_to_epoch_ms)
        .unwrap_or(0);
    let started_raw = started_raw.filter(|_| started_ms > 0);
    let (started_at_raw, started_at_label, started_at_sort_key_ms) =
        session_start_fields(started_raw, started_ms, path);
    let remote = summary
        .get("git_remotes")
        .and_then(Value::as_array)
        .and_then(|remotes| remotes.first())
        .and_then(|remote| {
            remote
                .as_str()
                .map(ToOwned::to_owned)
                .or_else(|| text_field(remote, "url"))
        });
    Ok(SessionSummary {
        harness: Harness::Grok,
        file_path: path.to_path_buf(),
        session_id,
        cwd,
        title,
        started_at_raw,
        started_at_label,
        started_at_sort_key_ms,
        git_branch: text_field(&summary, "head_branch"),
        git_commit: text_field(&summary, "head_commit"),
        repo_url: remote,
        model_provider: None,
        client_version: None,
        model: text_field(&summary, "current_model_id")
            .map(|model| model.strip_suffix("-build").unwrap_or(&model).to_string()),
        subagent_files: Vec::new(),
        remote: None,
    })
}

/// The text of the parts of a user message.
fn user_text(message: &Value) -> Option<String> {
    let parts = message.get("content")?;
    let text = match parts {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                (part.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| part.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// What a session did: its turns, messages, tool calls, and tokens. The
/// messages are in `chat_history.jsonl` next to the log the session is known
/// by; its tokens come from the same reader as the USAGE screen.
pub(crate) fn load_session_detail(path: &Path) -> Result<SessionDetail> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no directory", path.display()))?;
    let mut detail = SessionDetail {
        usage: crate::providers::grok::usage::session_tokens(path),
        ..SessionDetail::default()
    };
    let Ok(file) = File::open(dir.join(CHAT_FILE)) else {
        return Ok(detail);
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line.len() > MAX_CHAT_LINE_BYTES {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match record.get("type").and_then(Value::as_str).unwrap_or("") {
            "user" => {
                // Context that Grok adds for itself (a reminder, a compaction
                // note) has a `synthetic_reason`: not the person's own turn.
                let synthetic = record.get("synthetic_reason").is_some();
                if let Some(parts) = record.get("content").and_then(Value::as_array) {
                    detail.input_images += parts
                        .iter()
                        .filter(|part| {
                            part.get("type").and_then(Value::as_str).unwrap_or("text") != "text"
                        })
                        .count();
                }
                if let Some(text) = user_text(&record) {
                    let preview = truncate_single_line(&text, MAX_TURN_PREVIEW_CHARS);
                    if !synthetic {
                        detail.meaningful_user_turns.push(preview.clone());
                    }
                    detail.all_user_turns.push(preview);
                }
            }
            "assistant" => {
                detail.assistant_messages += 1;
                detail.tool_calls += record
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
            }
            "tool_result" => detail.tool_outputs += 1,
            "reasoning" => detail.thinking_blocks += 1,
            _ => {}
        }
    }
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::scan::build_catalog;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    const GROUP: &str = "%2Ftmp%2Fllmon-grok-history";
    const CWD: &str = "/tmp/llmon-grok-history";

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "llmon-grok-history-{label}-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn write_lines(path: &Path, lines: &[Value]) {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(path, text).expect("write lines");
    }

    /// A session directory with a summary, a chat, and one completed turn.
    fn make_session(sessions: &Path, id: &str, title: &str) -> PathBuf {
        let dir = sessions.join(GROUP).join(id);
        std::fs::create_dir_all(&dir).expect("session dir");
        std::fs::write(
            dir.join("summary.json"),
            serde_json::json!({
                "info": {"id": id, "cwd": CWD},
                "generated_title": title,
                "created_at": "2026-12-01T10:00:00.123456789Z",
                "current_model_id": "grok-4.6-build",
                "head_branch": "main",
                "head_commit": "abc123",
                "git_remotes": ["https://example.invalid/org/repo.git"]
            })
            .to_string(),
        )
        .expect("summary");
        write_lines(
            &dir.join(CHAT_FILE),
            &[
                serde_json::json!({"type": "system", "content": "rules"}),
                serde_json::json!({"type": "user", "synthetic_reason": "system_reminder",
                    "content": [{"type": "text", "text": "<reminder>context</reminder>"}]}),
                serde_json::json!({"type": "user",
                    "content": [{"type": "text", "text": "fix the parser"},
                                {"type": "image", "url": "x"}]}),
                serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "x"}),
                serde_json::json!({"type": "assistant", "content": "ok", "model_id": "grok-4.6-build",
                    "tool_calls": [{"id": "1", "name": "a", "arguments": "{}"},
                                   {"id": "2", "name": "b", "arguments": "{}"}]}),
                serde_json::json!({"type": "tool_result", "tool_call_id": "1", "content": "out"}),
                serde_json::json!({"type": "tool_result", "tool_call_id": "2", "content": "out"}),
                serde_json::json!({"type": "assistant", "content": "done"}),
            ],
        );
        write_lines(
            &dir.join("updates.jsonl"),
            &[serde_json::json!({
                "timestamp": 1_796_000_000,
                "params": {"update": {
                    "sessionUpdate": "turn_completed", "prompt_id": "p1",
                    "usage": {"inputTokens": 1000, "outputTokens": 100, "cachedReadTokens": 600,
                              "cacheCreationTokens": 0, "modelCalls": 2, "numTurns": 2,
                              "apiDurationMs": 5000}
                }}
            })],
        );
        dir.join("updates.jsonl")
    }

    #[test]
    fn a_session_is_listed_with_its_title_folder_time_model_and_git() {
        let root = temp_dir("summary");
        let sessions = root.join("sessions");
        let log = make_session(&sessions, "sess-a", "Fix the parser");
        let summary = scan_session_summary(&log).expect("summary");
        assert_eq!(summary.harness, Harness::Grok);
        assert_eq!(summary.session_id, "sess-a");
        assert_eq!(summary.title, "Fix the parser");
        assert_eq!(summary.model.as_deref(), Some("grok-4.6"));
        assert_eq!(summary.git_branch.as_deref(), Some("main"));
        assert_eq!(summary.git_commit.as_deref(), Some("abc123"));
        assert_eq!(
            summary.repo_url.as_deref(),
            Some("https://example.invalid/org/repo.git")
        );
        assert_eq!(
            summary.started_at_raw.as_deref(),
            Some("2026-12-01T10:00:00.123456789Z")
        );
        assert_eq!(summary.started_at_sort_key_ms, 1_796_119_200_123);
        assert_eq!(summary.file_path, log);
        // A Unix path is not an absolute path on Windows; the folder is read
        // the way the usage scan reads it.
        assert_eq!(
            Some(summary.cwd),
            crate::providers::grok::usage::resolve_session_cwd(&log)
                .or(Some(UNRESOLVED_SESSION_OWNER.to_string()))
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_detail_counts_turns_messages_tools_and_tokens() {
        let root = temp_dir("detail");
        let log = make_session(&root.join("sessions"), "sess-a", "t");
        let detail = load_session_detail(&log).expect("detail");
        // The person's turn is the meaningful one; the injected reminder is
        // only in the full list.
        assert_eq!(detail.meaningful_user_turns, vec!["fix the parser"]);
        assert_eq!(detail.all_user_turns.len(), 2);
        assert_eq!(detail.assistant_messages, 2);
        assert_eq!(detail.tool_calls, 2);
        assert_eq!(detail.tool_outputs, 2);
        assert_eq!(detail.thinking_blocks, 1);
        assert_eq!(detail.input_images, 1);
        // Tokens: the uncached part of the prompt, the cached part, and output.
        let usage = detail.usage.expect("usage");
        assert_eq!(
            (usage.input, usage.cache_read, usage.output),
            (400, 600, 100)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn subagent_sessions_are_attached_to_the_session_that_started_them() {
        let root = temp_dir("subagents");
        let sessions = root.join("sessions");
        let parent = make_session(&sessions, "parent", "Parent");
        let child = make_session(&sessions, "child", "Child");
        let grandchild = make_session(&sessions, "grandchild", "Grandchild");
        let lone = make_session(&sessions, "lone", "Lone");
        // The parent lists the child, the child lists the grandchild.
        for (owner, child_id) in [("parent", "child"), ("child", "grandchild")] {
            let meta = sessions
                .join(GROUP)
                .join(owner)
                .join(SUBAGENTS_DIR)
                .join(child_id);
            std::fs::create_dir_all(&meta).expect("subagent dir");
            std::fs::write(meta.join("meta.json"), "{}").expect("meta");
        }
        // Other logs of the sessions are not sessions.
        std::fs::write(sessions.join(GROUP).join("prompt_history.jsonl"), "{}\n").expect("log");

        let catalog = build_catalog(Harness::Grok, &sessions).expect("catalog");
        let listed: Vec<&SessionSummary> = catalog
            .projects
            .iter()
            .flat_map(|project| project.sessions.iter())
            .collect();
        let mut ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["lone", "parent"], "children are not listed alone");
        let parent_summary = listed.iter().find(|s| s.session_id == "parent").expect("p");
        let mut attached = parent_summary.subagent_files.clone();
        attached.sort();
        let mut expected = vec![child, grandchild];
        expected.sort();
        assert_eq!(attached, expected, "the whole chain is under the parent");
        assert_eq!(parent_summary.file_path, parent);
        assert!(listed
            .iter()
            .any(|s| s.session_id == "lone" && s.file_path == lone));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_session_without_a_summary_is_still_listed_from_its_folder() {
        let root = temp_dir("bare");
        let dir = root.join("sessions").join(GROUP).join("bare-id");
        std::fs::create_dir_all(&dir).expect("dir");
        write_lines(&dir.join("updates.jsonl"), &[serde_json::json!({"x": 1})]);
        let log = dir.join("updates.jsonl");
        let summary = scan_session_summary(&log).expect("summary");
        assert_eq!(summary.session_id, "bare-id");
        assert_eq!(summary.title, "Session bare-id");
        assert!(summary.started_at_sort_key_ms > 0, "the file time is used");
        // No chat log: the detail is only what the usage log has.
        let detail = load_session_detail(&log).expect("detail");
        assert!(detail.all_user_turns.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
