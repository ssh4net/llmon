//! Antigravity CLI conversation history. A conversation is a SQLite file
//! `conversations/<id>.db` (the file it is known by, as in the usage scan);
//! the title, the folder's last change, and the sub-agent links are in
//! `conversation_summaries.db` next to that folder, and the workspace, the
//! creation time, and the model in the conversation's own file. Sub-agents are
//! conversations of their own, linked to their parent in the summaries; they
//! are attached to the conversation at the top of the chain.
//!
//! Field notes are in `docs/sources.md`. The files are opened read-only and
//! llmon never starts `agy`.

use super::proto::Message;
use super::usage::{model_name, open_read_only, read_created_ms, read_workspace};
use crate::harness::Harness;
use crate::read::scan::{
    session_start_fields, truncate_single_line, SessionDetail, SessionSummary, MAX_TITLE_CHARS,
    MAX_TURN_PREVIEW_CHARS, UNRESOLVED_SESSION_OWNER,
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const SUMMARIES_DB: &str = "conversation_summaries.db";
/// Steps of a conversation, by `step_type`.
const STEP_USER_INPUT: i64 = 14;
const STEP_PLANNER_RESPONSE: i64 = 15;
/// Steps that are not a tool call: errors, checkpoints, system messages.
const STEP_ERROR: i64 = 17;
const STEP_CHECKPOINT: i64 = 23;
const STEP_SYSTEM_MESSAGE: i64 = 101;
/// `steps.status`: finished, cleared out later (the content is kept), failed.
const STATUS_DONE: i64 = 3;
const STATUS_CLEARED: i64 = 5;
const STATUS_ERROR: i64 = 7;
/// `metadata` field 3 of a step: the person typed it themselves.
const SOURCE_USER_EXPLICIT: u64 = 4;
/// Most prompts one conversation lists, and the largest step that is read.
const MAX_PROMPTS: usize = 1000;
const MAX_STEP_BYTES: i64 = 4 * 1024 * 1024;

/// The id of a conversation: its file name without the extension.
fn conversation_id(path: &Path) -> Option<String> {
    path.file_stem()?.to_str().map(ToOwned::to_owned)
}

/// `conversation_summaries.db` of the folder a conversation file is in.
fn summaries_path(conversation: &Path) -> Option<PathBuf> {
    Some(conversation.parent()?.parent()?.join(SUMMARIES_DB))
}

/// What the summaries say of one conversation.
#[derive(Debug, Default)]
struct SummaryRow {
    title: String,
    preview: String,
}

fn summary_row(connection: &Connection, id: &str) -> Option<SummaryRow> {
    connection
        .query_row(
            "SELECT title, preview FROM conversation_summaries WHERE conversation_id = ?1",
            [id],
            |row| {
                Ok(SummaryRow {
                    title: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    preview: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                })
            },
        )
        .ok()
}

/// The conversation that started this one: the summaries know it; without
/// them, field 5 of the conversation's own metadata does.
fn parent_in_file(connection: &Connection) -> Option<String> {
    let blob: Vec<u8> = connection
        .query_row(
            "SELECT data FROM trajectory_metadata_blob WHERE id = 'main'",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let parent = Message::parse(&blob)?.string(5)?.to_string();
    (!parent.is_empty()).then_some(parent)
}

/// Splits the conversations into top-level ones and sub-agent conversations,
/// keyed by the id of the conversation at the top of the chain.
pub(crate) fn split_subagent_files(
    candidates: Vec<PathBuf>,
) -> (Vec<PathBuf>, BTreeMap<String, Vec<PathBuf>>) {
    let mut parent_of: HashMap<String, String> = HashMap::new();
    let summaries = candidates
        .first()
        .and_then(|path| summaries_path(path))
        .filter(|path| path.is_file())
        .and_then(|path| open_read_only(&path).ok());
    if let Some(connection) = summaries.as_ref() {
        if let Ok(mut statement) = connection.prepare(
            "SELECT conversation_id, parent_conversation_id FROM conversation_summaries \
             WHERE parent_conversation_id IS NOT NULL AND parent_conversation_id != ''",
        ) {
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            });
            for (child, parent) in rows.into_iter().flatten().flatten() {
                if child != parent {
                    parent_of.insert(child, parent);
                }
            }
        }
    } else {
        // No summaries: ask each conversation.
        for path in &candidates {
            let (Some(id), Ok(connection)) = (conversation_id(path), open_read_only(path)) else {
                continue;
            };
            if let Some(parent) = parent_in_file(&connection).filter(|parent| *parent != id) {
                parent_of.insert(id, parent);
            }
        }
    }
    crate::read::scan::split_by_parent(candidates, &parent_of, conversation_id)
}

/// The selected model of a conversation (field `10/1/28` of its last executor
/// record, for example `gemini-4-argon-high`), without the effort.
fn selected_model(connection: &Connection) -> Option<String> {
    let blob: Vec<u8> = connection
        .query_row(
            "SELECT data FROM executor_metadata ORDER BY idx DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let id = Message::parse(&blob)?
        .message(10)?
        .message(1)?
        .string(28)?
        .to_string();
    Some(model_name(0, Some(&id)))
}

/// An RFC 3339 time (UTC, milliseconds) for a Unix time in milliseconds.
fn rfc3339_ms(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// The list metadata of a conversation.
pub(crate) fn scan_session_summary(path: &Path) -> Result<SessionSummary> {
    let session_id = conversation_id(path)
        .with_context(|| format!("{} has no conversation id", path.display()))?;
    let connection = open_read_only(path)?;
    let cwd = read_workspace(&connection).unwrap_or_else(|| UNRESOLVED_SESSION_OWNER.to_string());
    let created_ms = read_created_ms(&connection).filter(|ms| *ms > 0);
    let row = summaries_path(path)
        .filter(|path| path.is_file())
        .and_then(|path| open_read_only(&path).ok())
        .and_then(|summaries| summary_row(&summaries, &session_id))
        .unwrap_or_default();
    // The generated title; for a conversation that has none (a newer one, or
    // before it was named) the person's first prompt, then the preview.
    let title = [row.title.as_str()]
        .into_iter()
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| human_prompts(&connection, 1).into_iter().next())
        .or_else(|| Some(row.preview.trim().to_string()).filter(|text| !text.is_empty()))
        .map(|text| truncate_single_line(&text, MAX_TITLE_CHARS))
        .unwrap_or_else(|| format!("Session {session_id}"));
    let raw = created_ms.and_then(rfc3339_ms);
    let (started_at_raw, started_at_label, started_at_sort_key_ms) =
        session_start_fields(raw, created_ms.unwrap_or(0), path);
    Ok(SessionSummary {
        harness: Harness::Antigravity,
        file_path: path.to_path_buf(),
        session_id,
        cwd,
        title,
        started_at_raw,
        started_at_label,
        started_at_sort_key_ms,
        git_branch: None,
        git_commit: None,
        repo_url: None,
        model_provider: None,
        client_version: None,
        model: selected_model(&connection),
        subagent_files: Vec::new(),
        remote: None,
    })
}

/// The text of a user step: the answer the person typed (field `19/2`), or,
/// on a step that was cleared out later, its first item (`19/3/1`).
fn prompt_text(payload: &[u8]) -> Option<String> {
    let input = Message::parse(payload)?.message(19)?;
    let text = input
        .string(2)
        .or_else(|| input.message(3)?.string(1))?
        .trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The person's own prompts, oldest first, cut to a line each, at most
/// `limit`. Text that the agent or the system injected has another source.
fn human_prompts(connection: &Connection, limit: usize) -> Vec<String> {
    let Ok(mut statement) = connection.prepare(
        "SELECT metadata, step_payload FROM steps WHERE step_type = ?1 \
         AND length(step_payload) <= ?2 ORDER BY idx LIMIT ?3",
    ) else {
        return Vec::new();
    };
    let rows = statement.query_map(
        rusqlite::params![
            STEP_USER_INPUT,
            MAX_STEP_BYTES,
            i64::try_from(limit.saturating_mul(2)).unwrap_or(i64::MAX)
        ],
        |row| {
            Ok((
                row.get::<_, Option<Vec<u8>>>(0)?,
                row.get::<_, Option<Vec<u8>>>(1)?,
            ))
        },
    );
    let mut prompts = Vec::new();
    for (metadata, payload) in rows.into_iter().flatten().flatten() {
        // A step with no source is taken as the person's.
        let source =
            metadata
                .as_deref()
                .and_then(Message::parse)
                .map_or(SOURCE_USER_EXPLICIT, |message| match message.varint(3) {
                    0 => SOURCE_USER_EXPLICIT,
                    source => source,
                });
        if source != SOURCE_USER_EXPLICIT {
            continue;
        }
        if let Some(text) = payload.as_deref().and_then(prompt_text) {
            prompts.push(truncate_single_line(&text, MAX_TURN_PREVIEW_CHARS));
            if prompts.len() >= limit {
                break;
            }
        }
    }
    prompts
}

/// What a conversation did: the person's prompts, the assistant's replies and
/// thinking, the tool calls, and the tokens (from the same reader as the
/// USAGE screen).
pub(crate) fn load_session_detail(path: &Path) -> Result<SessionDetail> {
    let connection = open_read_only(path)?;
    let mut detail = SessionDetail {
        usage: super::usage::session_tokens(path),
        ..SessionDetail::default()
    };
    let prompts = human_prompts(&connection, MAX_PROMPTS);
    detail.meaningful_user_turns = prompts.clone();
    detail.all_user_turns = prompts;

    // Replies and thinking: the planner steps. Most of them only call tools,
    // so a reply is a step with text.
    if let Ok(mut statement) = connection.prepare(
        "SELECT step_payload FROM steps WHERE step_type = ?1 AND length(step_payload) <= ?2",
    ) {
        let rows = statement.query_map(
            rusqlite::params![STEP_PLANNER_RESPONSE, MAX_STEP_BYTES],
            |row| row.get::<_, Option<Vec<u8>>>(0),
        );
        for payload in rows.into_iter().flatten().flatten().flatten() {
            let Some(response) = Message::parse(&payload).and_then(|step| step.message(20)) else {
                continue;
            };
            let non_empty =
                |number: u32| response.bytes(number).is_some_and(|text| !text.is_empty());
            if non_empty(1) {
                detail.assistant_messages += 1;
            }
            if non_empty(3) || non_empty(16) {
                detail.thinking_blocks += 1;
            }
        }
    }

    // Tool calls: every other step that names a tool (`metadata` field 4).
    // The calls are counted from the steps, not from the planner's lists,
    // which a cleared step loses.
    if let Ok(mut statement) = connection.prepare(
        "SELECT metadata, status FROM steps WHERE step_type NOT IN (?1, ?2, ?3, ?4, ?5) \
         AND length(metadata) <= ?6",
    ) {
        let rows = statement.query_map(
            rusqlite::params![
                STEP_USER_INPUT,
                STEP_PLANNER_RESPONSE,
                STEP_ERROR,
                STEP_CHECKPOINT,
                STEP_SYSTEM_MESSAGE,
                MAX_STEP_BYTES
            ],
            |row| {
                Ok((
                    row.get::<_, Option<Vec<u8>>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                ))
            },
        );
        for (metadata, status) in rows.into_iter().flatten().flatten() {
            let is_call = metadata
                .as_deref()
                .and_then(Message::parse)
                .is_some_and(|message| message.has(4));
            if !is_call {
                continue;
            }
            detail.tool_calls += 1;
            if matches!(
                status,
                Some(STATUS_DONE) | Some(STATUS_CLEARED) | Some(STATUS_ERROR)
            ) {
                detail.tool_outputs += 1;
            }
        }
    }
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::super::proto::encode::{bytes_field, varint_field};
    use super::*;
    use crate::read::scan::build_catalog;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    const WORKSPACE: &str = "/tmp/llmon-agy-history";

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "llmon-agy-history-{label}-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("conversations")).expect("create temp dir");
        path
    }

    /// `trajectory_metadata_blob`: workspace (7), creation time (2/1), and the
    /// id in fields 5 and 6 (the conversation's own, or its parent's).
    fn make_conversation(root: &Path, id: &str, metadata_id: &str, model: Option<&str>) -> PathBuf {
        let path = root.join("conversations").join(format!("{id}.db"));
        let connection = Connection::open(&path).expect("create db");
        connection
            .execute_batch(
                "CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);
                 CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER NOT NULL DEFAULT 0,
                                     status INTEGER NOT NULL DEFAULT 0, metadata BLOB, step_payload BLOB);
                 CREATE TABLE executor_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
            )
            .expect("schema");
        let meta = [
            bytes_field(5, metadata_id.as_bytes()),
            bytes_field(6, metadata_id.as_bytes()),
            bytes_field(7, format!("file://{WORKSPACE}").as_bytes()),
            bytes_field(2, &varint_field(1, 1_796_119_200)),
        ]
        .concat();
        connection
            .execute(
                "INSERT INTO trajectory_metadata_blob (id, data) VALUES ('main', ?1)",
                [meta],
            )
            .expect("meta");
        if let Some(model) = model {
            let executor = bytes_field(10, &bytes_field(1, &bytes_field(28, model.as_bytes())));
            connection
                .execute(
                    "INSERT INTO executor_metadata (idx, data) VALUES (0, ?1)",
                    [executor],
                )
                .expect("executor");
        }
        path
    }

    fn make_summaries(root: &Path, rows: &[(&str, &str, &str, &str)]) {
        let connection = Connection::open(root.join(SUMMARIES_DB)).expect("summaries db");
        connection
            .execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY,
                     title TEXT, preview TEXT, parent_conversation_id TEXT);",
            )
            .expect("schema");
        for (id, title, preview, parent) in rows {
            connection
                .execute(
                    "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![id, title, preview, parent],
                )
                .expect("row");
        }
    }

    #[test]
    fn a_conversation_is_listed_with_its_title_folder_time_and_model() {
        let root = temp_dir("summary");
        let path = make_conversation(&root, "conv-a", "conv-a", Some("gemini-4-argon-high"));
        make_summaries(&root, &[("conv-a", "Fix the parser", "first prompt", "")]);
        let summary = scan_session_summary(&path).expect("summary");
        assert_eq!(summary.harness, Harness::Antigravity);
        assert_eq!(summary.session_id, "conv-a");
        assert_eq!(summary.title, "Fix the parser");
        assert_eq!(summary.cwd.replace('\\', "/").trim_start_matches('/'), {
            WORKSPACE.trim_start_matches('/')
        });
        assert_eq!(summary.started_at_sort_key_ms, 1_796_119_200_000);
        assert_eq!(summary.model.as_deref(), Some("gemini-4-argon"));
        assert_eq!(summary.file_path, path);
        let _ = std::fs::remove_dir_all(root);
    }

    /// `metadata` of a step: its source and, for a tool call, the tool.
    fn step_metadata(source: u64, tool: Option<&str>) -> Vec<u8> {
        let mut fields = vec![varint_field(3, source)];
        if let Some(tool) = tool {
            fields.push(bytes_field(
                4,
                &[bytes_field(1, b"call-1"), bytes_field(2, tool.as_bytes())].concat(),
            ));
        }
        fields.concat()
    }

    fn add_step(
        connection: &Connection,
        idx: i64,
        kind: i64,
        status: i64,
        metadata: &[u8],
        payload: &[u8],
    ) {
        connection
            .execute(
                "INSERT INTO steps (idx, step_type, status, metadata, step_payload) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![idx, kind, status, metadata, payload],
            )
            .expect("step");
    }

    /// A user step: the answer in 19/2, or only the items list (19/3/1), as a
    /// cleared step has it.
    fn user_payload(text: &str, cleared: bool) -> Vec<u8> {
        let input = if cleared {
            bytes_field(3, &bytes_field(1, text.as_bytes()))
        } else {
            bytes_field(2, text.as_bytes())
        };
        bytes_field(19, &input)
    }

    fn planner_payload(response: &str, thinking: &str) -> Vec<u8> {
        let mut fields = Vec::new();
        if !response.is_empty() {
            fields.push(bytes_field(1, response.as_bytes()));
        }
        if !thinking.is_empty() {
            fields.push(bytes_field(3, thinking.as_bytes()));
        }
        bytes_field(20, &fields.concat())
    }

    #[test]
    fn the_detail_counts_prompts_replies_thinking_and_tool_calls() {
        let root = temp_dir("detail");
        let path = make_conversation(&root, "conv-a", "conv-a", None);
        let connection = Connection::open(&path).expect("open");
        let human = step_metadata(4, None);
        add_step(
            &connection,
            0,
            14,
            5,
            &human,
            &user_payload("first prompt", true),
        );
        add_step(
            &connection,
            1,
            15,
            5,
            &step_metadata(2, None),
            &planner_payload("", ""),
        );
        add_step(
            &connection,
            2,
            14,
            3,
            &human,
            &user_payload("second prompt", false),
        );
        // Context injected by the system is not the person's turn.
        add_step(
            &connection,
            3,
            14,
            3,
            &step_metadata(5, None),
            &user_payload("injected", false),
        );
        add_step(
            &connection,
            4,
            101,
            3,
            &step_metadata(5, Some("not-a-call")),
            b"",
        );
        add_step(
            &connection,
            5,
            15,
            3,
            &step_metadata(2, None),
            &planner_payload("a reply", "a thought"),
        );
        add_step(
            &connection,
            6,
            15,
            3,
            &step_metadata(2, None),
            &planner_payload("", "only thinking"),
        );
        add_step(
            &connection,
            7,
            132,
            3,
            &step_metadata(2, Some("read_file")),
            b"",
        );
        add_step(
            &connection,
            8,
            132,
            6,
            &step_metadata(2, Some("run_command")),
            b"",
        );
        add_step(
            &connection,
            9,
            132,
            7,
            &step_metadata(2, Some("edit_file")),
            b"",
        );
        add_step(&connection, 10, 23, 3, &step_metadata(5, None), b"");
        drop(connection);

        let detail = load_session_detail(&path).expect("detail");
        assert_eq!(
            detail.meaningful_user_turns,
            vec!["first prompt", "second prompt"]
        );
        assert_eq!(detail.all_user_turns, detail.meaningful_user_turns);
        assert_eq!(
            detail.assistant_messages, 1,
            "only a planner step with text"
        );
        assert_eq!(detail.thinking_blocks, 2);
        assert_eq!(detail.tool_calls, 3, "three tool steps, not the system one");
        assert_eq!(detail.tool_outputs, 2, "the cancelled call has no output");
        assert!(detail.usage.is_none(), "no model calls were recorded");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_conversation_without_a_title_is_named_by_its_first_prompt() {
        let root = temp_dir("first-prompt");
        let path = make_conversation(&root, "conv-a", "conv-a", None);
        let connection = Connection::open(&path).expect("open");
        add_step(
            &connection,
            0,
            14,
            3,
            &step_metadata(4, None),
            &user_payload("Explain\nthe   build", false),
        );
        drop(connection);
        make_summaries(&root, &[("conv-a", "", "preview text", "")]);
        let summary = scan_session_summary(&path).expect("summary");
        assert_eq!(summary.title, "Explain the build");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_title_falls_back_to_the_preview_and_then_to_the_id() {
        let root = temp_dir("title");
        let path = make_conversation(&root, "conv-a", "conv-a", None);
        make_summaries(&root, &[("conv-a", "  ", "The first prompt", "")]);
        assert_eq!(
            scan_session_summary(&path).expect("summary").title,
            "The first prompt"
        );
        let other = make_conversation(&root, "conv-b", "conv-b", None);
        assert_eq!(
            scan_session_summary(&other).expect("summary").title,
            "Session conv-b",
            "a conversation the summaries do not know"
        );
        // Without the summaries file at all.
        std::fs::remove_file(root.join(SUMMARIES_DB)).expect("remove");
        assert_eq!(
            scan_session_summary(&path).expect("summary").title,
            "Session conv-a"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sub_agent_conversations_are_attached_to_the_conversation_at_the_top() {
        let root = temp_dir("nesting");
        let parent = make_conversation(&root, "parent", "parent", None);
        let child = make_conversation(&root, "child", "parent", None);
        let grandchild = make_conversation(&root, "grandchild", "child", None);
        let lone = make_conversation(&root, "lone", "lone", None);
        make_summaries(
            &root,
            &[
                ("parent", "Parent", "", ""),
                ("child", "Child", "", "parent"),
                ("grandchild", "Grandchild", "", "child"),
                ("lone", "Lone", "", ""),
            ],
        );
        let catalog =
            build_catalog(Harness::Antigravity, &root.join("conversations")).expect("catalog");
        let listed: Vec<&SessionSummary> = catalog
            .projects
            .iter()
            .flat_map(|project| project.sessions.iter())
            .collect();
        let mut ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["lone", "parent"]);
        let mut attached = listed
            .iter()
            .find(|s| s.session_id == "parent")
            .expect("parent")
            .subagent_files
            .clone();
        attached.sort();
        let mut expected = vec![child, grandchild];
        expected.sort();
        assert_eq!(attached, expected);
        assert!(listed.iter().any(|s| s.file_path == lone));
        assert!(listed.iter().any(|s| s.file_path == parent));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn without_the_summaries_the_conversations_name_their_parent() {
        let root = temp_dir("fallback");
        make_conversation(&root, "parent", "parent", None);
        let child = make_conversation(&root, "child", "parent", None);
        let candidates = vec![root.join("conversations").join("parent.db"), child.clone()];
        let (top, nested) = split_subagent_files(candidates);
        assert_eq!(top, vec![root.join("conversations").join("parent.db")]);
        assert_eq!(nested.get("parent"), Some(&vec![child]));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_loop_of_parents_does_not_hide_the_conversations() {
        let root = temp_dir("loop");
        make_conversation(&root, "a", "a", None);
        make_conversation(&root, "b", "b", None);
        make_summaries(&root, &[("a", "A", "", "b"), ("b", "B", "", "a")]);
        let catalog =
            build_catalog(Harness::Antigravity, &root.join("conversations")).expect("catalog");
        let count: usize = catalog.projects.iter().map(|p| p.sessions.len()).sum();
        assert_eq!(count, 2, "both are listed, none is lost");
        let _ = std::fs::remove_dir_all(root);
    }
}
