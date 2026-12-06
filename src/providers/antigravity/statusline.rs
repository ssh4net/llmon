//! Status-line bridge for the Antigravity CLI. `agy` runs the configured
//! `statusLine.command` whenever its agent state changes and pipes a JSON
//! object to it on stdin (documented at antigravity.google/docs/cli/statusline).
//! The object carries `quota`: the buckets of the account's quota with the
//! share that is left and the reset time. `llmon agy-statusline` records a
//! sanitized copy in `<llmon-home>/agy-statusline.json` and prints a compact
//! line; the TUI reads that file.
//!
//! This is the only way llmon learns the quota of `agy`, and it makes no
//! request of its own: `agy` starts the command, with data it already holds.
//! llmon never starts `agy`, calls Google, or reads its credentials (the
//! terms forbid using the tokens in third-party software).
//!
//! The command must never break the status line: every failure degrades to a
//! short line and exit code 0, and `agy` disables a hook that fails 30 times
//! in a row, runs it at most every 300 ms, and stops it after 5 seconds.
//!
//! The payload also carries the account's e-mail, the working directory, the
//! transcript path, and the conversation title. None of them is kept: the
//! other fields are recorded by name only (`seen_keys`).

use crate::providers::run_wrapped;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CAPTURE_FILE_NAME: &str = "agy-statusline.json";
const CAPTURE_SCHEMA_VERSION: u32 = 1;
const MAX_INPUT_BYTES: u64 = 1024 * 1024;
const MAX_CAPTURE_BYTES: u64 = 64 * 1024;
/// An unchanged capture is written again after this long, so its age stays
/// true while `agy` keeps running.
const REFRESH_SECS: i64 = 30;
const MAX_TEXT_CHARS: usize = 200;
const MAX_KEY_CHARS: usize = 80;
const MAX_ITEMS: usize = 32;
const MAX_DEPTH: usize = 5;
/// Buckets shown on the printed line.
const MAX_LINE_BUCKETS: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct StoredModel {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

/// What is kept of one status-line payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Capture {
    schema_version: u32,
    /// Unix seconds when the payload arrived.
    captured_at: i64,
    /// Names of the top-level fields of the payload; their values are not
    /// kept.
    #[serde(default)]
    seen_keys: Vec<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    plan_tier: Option<String>,
    #[serde(default)]
    model: Option<StoredModel>,
    #[serde(default)]
    agent_state: Option<String>,
    /// `context_window.used_percentage`, 0-100.
    #[serde(default)]
    context_used_percent: Option<f64>,
    /// The `quota` object as sent, with its text bounded and cleaned.
    #[serde(default)]
    quota: Option<Value>,
}

impl Capture {
    fn has_quota(&self) -> bool {
        self.quota
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|buckets| !buckets.is_empty())
    }

    /// The same data at another time.
    fn same_data(&self, other: &Capture) -> bool {
        Capture {
            captured_at: other.captured_at,
            ..self.clone()
        } == *other
    }
}

/// Entry point of `llmon agy-statusline`. Reads the status-line JSON from
/// stdin, records the quota, and prints a status line (or the output of the
/// wrapped command).
pub fn run(llmon_home: Option<&Path>, wrap: Option<&str>) {
    let mut input = Vec::new();
    let _ = std::io::stdin()
        .take(MAX_INPUT_BYTES)
        .read_to_end(&mut input);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(0));
    let line = process(&input, llmon_home, wrap, now);
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(line.as_bytes());
    if !line.ends_with('\n') {
        let _ = stdout.write_all(b"\n");
    }
    let _ = stdout.flush();
}

/// Records one payload and returns the line to print.
fn process(input: &[u8], llmon_home: Option<&Path>, wrap: Option<&str>, now: i64) -> String {
    let parsed = serde_json::from_slice::<Value>(input).ok();
    if let (Some(home), Some(value)) = (llmon_home, parsed.as_ref()) {
        let capture = capture(value, now);
        let existing = load_capture(home);
        if should_write(existing.as_ref(), &capture) {
            let _ = store(home, &capture);
        }
    }
    wrap.and_then(|command| run_wrapped(command, input))
        .unwrap_or_else(|| {
            parsed
                .as_ref()
                .map(status_text)
                .unwrap_or_else(|| "llmon".to_string())
        })
}

/// Text of a field, cleaned and bounded.
fn clean_text(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

fn text_field(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let text = clean_text(value?.as_str()?, max_chars);
    (!text.is_empty()).then_some(text)
}

/// A value of the payload with every string cleaned and bounded, and the
/// size and depth of what is kept limited.
fn sanitize(value: &Value, depth: usize) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Some(value.clone()),
        Value::String(text) => Some(Value::String(clean_text(text, MAX_TEXT_CHARS))),
        Value::Array(items) if depth < MAX_DEPTH => Some(Value::Array(
            items
                .iter()
                .take(MAX_ITEMS)
                .filter_map(|item| sanitize(item, depth + 1))
                .collect(),
        )),
        Value::Object(map) if depth < MAX_DEPTH => {
            let mut out = Map::new();
            for (key, item) in map.iter().take(MAX_ITEMS) {
                if let Some(item) = sanitize(item, depth + 1) {
                    out.insert(clean_text(key, MAX_KEY_CHARS), item);
                }
            }
            Some(Value::Object(out))
        }
        _ => None,
    }
}

fn capture(input: &Value, now: i64) -> Capture {
    let mut seen_keys: Vec<String> = input
        .as_object()
        .map(|map| {
            map.keys()
                .take(MAX_ITEMS * 2)
                .map(|key| clean_text(key, MAX_KEY_CHARS))
                .collect()
        })
        .unwrap_or_default();
    seen_keys.sort();
    let model = input
        .get("model")
        .filter(|model| model.is_object())
        .map(|model| StoredModel {
            id: text_field(model.get("id"), MAX_TEXT_CHARS),
            display_name: text_field(model.get("display_name"), MAX_TEXT_CHARS),
            effort: text_field(model.get("effort"), MAX_TEXT_CHARS),
        });
    Capture {
        schema_version: CAPTURE_SCHEMA_VERSION,
        captured_at: now,
        seen_keys,
        version: text_field(input.get("version"), 40),
        plan_tier: text_field(input.get("plan_tier"), 80),
        model,
        agent_state: text_field(input.get("agent_state"), 40),
        context_used_percent: input
            .get("context_window")
            .and_then(|window| window.get("used_percentage"))
            .and_then(Value::as_f64)
            .filter(|percent| percent.is_finite()),
        quota: input
            .get("quota")
            .filter(|quota| quota.is_object())
            .and_then(|quota| sanitize(quota, 0)),
    }
}

/// Whether a new capture is recorded: when its data changed, when the file is
/// older than `REFRESH_SECS`, and not when it would replace a capture that has
/// the quota with one that has none (an early call, before the first model
/// response, comes without it).
fn should_write(existing: Option<&Capture>, new: &Capture) -> bool {
    let Some(existing) = existing else {
        // The first payload is kept even without a quota: its field names
        // are what is learnt from it.
        return true;
    };
    if existing.has_quota() && !new.has_quota() {
        return false;
    }
    !existing.same_data(new) || new.captured_at.saturating_sub(existing.captured_at) >= REFRESH_SECS
}

fn store(llmon_home: &Path, capture: &Capture) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(capture).context("Unable to encode the capture")?;
    crate::storage::write_private_file_atomic(&llmon_home.join(CAPTURE_FILE_NAME), &bytes)
}

/// The recorded capture; `None` when there is none or it cannot be read.
fn load_capture(llmon_home: &Path) -> Option<Capture> {
    let path = llmon_home.join(CAPTURE_FILE_NAME);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_CAPTURE_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(&path).ok()?).ok()
}

/// The line `agy` shows: the model, the context used, and the share of each
/// quota bucket that is left.
fn status_text(input: &Value) -> String {
    let model = input
        .get("model")
        .and_then(|model| model.get("display_name").or_else(|| model.get("id")))
        .and_then(Value::as_str)
        .unwrap_or("agy");
    let mut parts = vec![ascii(model)];
    if let Some(used) = input
        .get("context_window")
        .and_then(|window| window.get("used_percentage"))
        .and_then(Value::as_f64)
        .filter(|used| used.is_finite())
    {
        parts.push(format!("ctx {}%", used.round() as i64));
    }
    let quota = input.get("quota").and_then(Value::as_object);
    let mut buckets = 0;
    for (id, bucket) in quota.into_iter().flatten().take(MAX_LINE_BUCKETS) {
        buckets += 1;
        if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
            parts.push(format!("{} off", ascii(id)));
        } else if let Some(fraction) = bucket.get("remaining_fraction").and_then(Value::as_f64) {
            let left = (fraction * 100.0).clamp(0.0, 100.0).round() as i64;
            parts.push(format!("{} {left}% left", ascii(id)));
        } else if let Some(amount) = bucket.get("remaining_amount").and_then(Value::as_f64) {
            parts.push(format!("{} {} left", ascii(id), amount.round() as i64));
        }
    }
    if buckets == 0 {
        parts.push("no quota yet".to_string());
    }
    parts.join(" | ")
}

/// Printable ASCII only, and short.
fn ascii(text: &str) -> String {
    text.chars()
        .take(40)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "llmon-agy-statusline-{label}-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    /// A payload with the documented fields and made-up values, including the
    /// private ones.
    fn sample_input() -> Value {
        serde_json::json!({
            "version": "1.5.3",
            "product": "antigravity",
            "email": "someone@example.invalid",
            "cwd": "/home/user/secret-project",
            "transcript_path": "/home/user/.gemini/transcripts/abc",
            "conversation_id": "conv-0001",
            "conversation_title": "private prompt words",
            "workspace": {"current_dir": "/home/user/secret-project"},
            "model": {"id": "gemini-4-argon", "display_name": "Gemini 4 Argon", "effort": "high"},
            "plan_tier": "pro",
            "agent_state": "working",
            "context_window": {"used_percentage": 12.4, "context_window_size": 256000},
            "cost": {"total_usd": 0.5, "estimated": true},
            "quota": {
                "gemini-weekly": {
                    "remaining_fraction": 0.9378,
                    "reset_time": "2026-12-20T07:50:32Z",
                    "reset_in_seconds": 560580
                },
                "claude-5h": {"remaining_amount": 12, "reset_time": "2026-12-06T12:00:00Z"},
                "other": {"disabled": true}
            }
        })
    }

    #[test]
    fn the_capture_keeps_the_quota_and_none_of_the_private_fields() {
        let capture = capture(&sample_input(), 1_800_000_000);
        let text = serde_json::to_string(&capture).expect("encode");
        for private in [
            "someone@example",
            "secret-project",
            "transcripts",
            "conv-0001",
            "private prompt",
        ] {
            assert!(!text.contains(private), "{private} kept in {text}");
        }
        // Their names are known, their values are not.
        for key in ["email", "cwd", "conversation_title", "transcript_path"] {
            assert!(capture.seen_keys.iter().any(|seen| seen == key), "{key}");
        }
        assert_eq!(capture.version.as_deref(), Some("1.5.3"));
        assert_eq!(capture.plan_tier.as_deref(), Some("pro"));
        assert_eq!(capture.agent_state.as_deref(), Some("working"));
        assert_eq!(capture.context_used_percent, Some(12.4));
        assert_eq!(
            capture
                .model
                .as_ref()
                .and_then(|m| m.display_name.as_deref()),
            Some("Gemini 4 Argon")
        );
        let quota = capture.quota.expect("quota");
        assert_eq!(quota["gemini-weekly"]["remaining_fraction"], 0.9378);
        assert_eq!(quota["gemini-weekly"]["reset_in_seconds"], 560580);
        assert_eq!(quota["other"]["disabled"], true);
    }

    #[test]
    fn what_is_kept_is_bounded_and_cleaned() {
        let long = "x".repeat(5000);
        let deep = serde_json::json!({"a": {"b": {"c": {"d": {"e": {"f": {"g": 1}}}}}}});
        let mut many = Map::new();
        for index in 0..100 {
            many.insert(format!("bucket-{index:03}"), serde_json::json!(index));
        }
        let input = serde_json::json!({
            "quota": {"id\u{7}": {"text": long, "deep": deep}, "many": Value::Object(many)},
            "plan_tier": long,
        });
        let capture = capture(&input, 1);
        let quota = capture.quota.expect("quota");
        assert!(quota.get("id").is_some(), "control characters are removed");
        assert_eq!(
            quota["id"]["text"].as_str().map(str::len),
            Some(MAX_TEXT_CHARS)
        );
        assert_eq!(quota["many"].as_object().map(Map::len), Some(MAX_ITEMS));
        assert!(
            quota["id"]["deep"]["a"]["b"]["c"]["d"].get("e").is_none(),
            "depth is bounded"
        );
        assert_eq!(capture.plan_tier.as_deref().map(str::len), Some(80));
    }

    #[test]
    fn the_printed_line_has_the_model_the_context_and_the_buckets() {
        assert_eq!(
            status_text(&sample_input()),
            "Gemini 4 Argon | ctx 12% | claude-5h 12 left | gemini-weekly 94% left | other off"
        );
        assert_eq!(status_text(&serde_json::json!({})), "agy | no quota yet");
        assert_eq!(
            status_text(&serde_json::json!({"model": {"display_name": "G\u{e9}mini"}})),
            "G?mini | no quota yet"
        );
    }

    #[test]
    fn a_capture_is_written_when_it_changed_or_is_old_and_never_loses_the_quota() {
        let with_quota = capture(&sample_input(), 1_000);
        let without = capture(&serde_json::json!({"version": "1.5.3"}), 1_001);
        // The first payload is kept, with or without a quota.
        assert!(should_write(None, &without));
        assert!(should_write(None, &with_quota));
        // The same data soon after is not written again, a minute later it is.
        let same_soon = capture(&sample_input(), 1_005);
        let same_later = capture(&sample_input(), 1_000 + REFRESH_SECS);
        assert!(!should_write(Some(&with_quota), &same_soon));
        assert!(should_write(Some(&with_quota), &same_later));
        // A change is written at once.
        let mut changed_input = sample_input();
        changed_input["quota"]["gemini-weekly"]["remaining_fraction"] = serde_json::json!(0.9);
        assert!(should_write(
            Some(&with_quota),
            &capture(&changed_input, 1_001)
        ));
        // A payload without the quota never replaces one that has it.
        assert!(!should_write(Some(&with_quota), &without));
        // ...but a capture without one is replaced by the first with one.
        assert!(should_write(Some(&without), &with_quota));
    }

    #[test]
    fn a_payload_is_recorded_privately_and_the_line_is_printed() {
        let home = temp_dir("process");
        let input = sample_input().to_string();
        let line = process(input.as_bytes(), Some(&home), None, 1_800_000_000);
        assert!(line.contains("gemini-weekly 94% left"), "{line}");
        let stored = load_capture(&home).expect("stored");
        assert_eq!(stored.captured_at, 1_800_000_000);
        assert!(stored.has_quota());
        let file = std::fs::read_to_string(home.join(CAPTURE_FILE_NAME)).expect("file");
        assert!(!file.contains("someone@example"), "{file}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join(CAPTURE_FILE_NAME))
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Garbage in, a short line out, and nothing is stored over the capture.
        assert_eq!(
            process(b"not json", Some(&home), None, 1_800_000_100),
            "llmon"
        );
        assert_eq!(
            load_capture(&home).expect("kept").captured_at,
            1_800_000_000
        );
        // Without a home nothing is written and the line is still printed.
        assert!(process(input.as_bytes(), None, None, 1).contains("94% left"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn a_wrapped_command_gets_the_payload_and_its_output_is_printed() {
        let home = temp_dir("wrap");
        let input = serde_json::json!({"quota": {"q": {"remaining_fraction": 0.5}}}).to_string();
        let line = process(input.as_bytes(), Some(&home), Some("echo wrapped"), 1);
        assert_eq!(line.trim(), "wrapped");
        // The quota is recorded all the same.
        assert!(load_capture(&home).expect("stored").has_quota());
        // A wrapped command that fails falls back to llmon's own line.
        let line = process(input.as_bytes(), Some(&home), Some("exit 3"), 2);
        assert!(line.contains("q 50% left"), "{line}");
        let _ = std::fs::remove_dir_all(home);
    }
}
