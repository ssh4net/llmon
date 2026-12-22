# Claude data sources

Field-level notes for the Claude Code live-limit sources (ported from
ClaudeMon; `PLAN.md` section 1 lists the sources of every harness). S1 and
S5 are ClaudeMon's source labels.
Observed 2026-09-26 with Claude Code 2.1.283 on a subscription account.
Only field names and value types are recorded here; no tokens or account
values.

## S1. OAuth usage endpoint (undocumented)

Request:

```
GET https://api.anthropic.com/api/oauth/usage
Authorization: Bearer <claudeAiOauth.accessToken>
anthropic-beta: oauth-2025-04-20
```

No rate-limit headers were returned.

Credentials file `<claude-dir>/.credentials.json` (Linux/Windows; macOS uses
the Keychain): `claudeAiOauth.{accessToken, refreshToken, expiresAt (ms),
refreshTokenExpiresAt, scopes[], subscriptionType ("pro", "max", ...),
rateLimitTier}`. llmon must never refresh or rewrite this file; when the
access token is expired it reports "stale token, run Claude Code".

Response (top level):

| Field | Type | Notes |
|-------|------|-------|
| `five_hour`, `seven_day` | window or null | `utilization` (0-100 float), `resets_at` (RFC 3339 with offset), `limit_dollars`, `used_dollars`, `remaining_dollars`, `locked_reason` |
| `seven_day_opus`, `seven_day_sonnet`, `seven_day_oauth_apps`, `seven_day_cowork`, ... | window or null | Legacy per-scope windows |
| many code-named keys (`nimbus_quill`, `amber_gauge`, ...) | window or null | Unstable internal names; ignore |
| `limits[]` | array | **Preferred.** Self-describing list, see below |
| `extra_usage` | object | `is_enabled`, `monthly_limit`, `used_credits`, `utilization`, `currency`, `decimal_places`, `disabled_reason`, `user_disabled`, `spend_limit_reached`, `credits_ever_enabled`, `daily`, `weekly` |
| `spend` | object | `used{amount_minor, currency, exponent}`, `limit`, `percent`, `severity`, `enabled`, `disabled_reason`, `cap`, `balance`, `auto_reload`, `disclaimer`, `can_purchase_credits`, `can_toggle` |
| `seven_day_breakdown` | object | `as_of`, `window_started_at`, `rows[]{key, display_name, percent}`; keys seen: `claude_code`, `chat`, `cowork`, `other` |
| `member_dashboard_available` | bool | |

`limits[]` entries:

| Field | Type | Values seen |
|-------|------|-------------|
| `kind` | string | `session`, `weekly_all`, `weekly_scoped` |
| `group` | string | `session`, `weekly` |
| `percent` | integer | 0-100 |
| `severity` | string | `normal` (others expected: warning/critical) |
| `resets_at` | RFC 3339 string or null | |
| `scope` | object or null | `model{id, display_name}`, `surface` |
| `is_active` | bool | Which limit currently binds |

Mapping to `limits::AccountRateLimits`: `session` -> `primary`
(300-minute window), `weekly_all` -> `secondary` (10080-minute window),
each `weekly_scoped` -> one entry in `buckets` named after
`scope.model.display_name`. `extra_usage`/`spend` replace the Codex
credits summary; `seven_day_breakdown` is a new "by surface" row.

## S6. `claude -p /usage` (undocumented; fallback of S5)

`claude -p "/usage" --output-format json --verbose --no-session-persistence --safe-mode`
runs the `/usage` screen as a local command: no model call (zero tokens, zero
cost, about 3 s), and Claude Code makes the usage request with its own login.
Observed 2026-10-21 with Claude Code 2.1.304 on a subscription account.

- `--verbose` makes the output the full event list. Without it, the `verbose`
  setting of the user's Claude Code decides, and it is off by default: the
  output is then only the `result` event (see below). Seen on 2.1.304 with
  the setting off (macOS: one object) and on (Linux: array). On 2.1.306 with
  the setting forced off for one call (`--settings '{"verbose":false}'`) the
  output is one object, and the array again once `--verbose` is added. Not
  yet seen on the macOS build with `--verbose`.
- `--no-session-persistence` leaves no transcript (without it every call
  writes a session file that the usage scan and HISTORY would count).
- `--safe-mode` skips hooks, MCP servers, and plugins; versions that do not
  know the flag fail with `unknown option`, and llmon repeats the call
  without it.
- Output is a JSON array of events (`system` init, an `assistant` event, a
  `result`). The `assistant` event has `local_command_source` (the text
  people read) and `usage_report`:
  `{session{total_cost_usd, ...}, rate_limits{limits[], extra_usage{is_enabled,
  monthly_limit, used_credits, utilization, currency}}}`.
- `rate_limits.limits[]` has the same entries as S1 (`kind`, `group`,
  `percent`, `resets_at` as RFC 3339, `scope`, `severity`, `is_active`), so it
  goes through the same parser. Per-model weekly limits are included.
- Without verbose mode the output is only the `result` event, one JSON
  object whose `result` is the text and which has no `usage_report` (the
  default setting; seen on macOS with 2.1.304). If a build prints no report
  even with `--verbose`, llmon reads the text lines
  `Current session: 6% used - resets Oct 21 at 8:20pm (Region/City)` and
  `Current week (all models)` / `Current week (<model>)` (the separator is a
  middle dot). The date is `Oct 21 at 8:20pm` in one build and
  `Oct 21, 8:20pm` in another; the year is missing, the minute is rounded,
  and the zone is the machine's own, so llmon reads it in its local zone.
  The text has no extra usage and no active limit. A reset that does not
  parse leaves the percentage without a countdown. The report wins when both
  are there.
- An account with usage credits and no 5-hour or weekly meters (pay-as-you-go
  with a monthly spend limit) has `rate_limits.limits[]` empty, and
  `rate_limits.extra_usage` holds the spend: `is_enabled`, `monthly_limit`,
  `used_credits`, `utilization` (percent), `currency`, with the amounts in
  minor units of the currency (cents for USD). Claude Code's own schema notes
  (strings in 2.1.322) say `limits[]` is empty when the server reported no
  meters, and `rate_limits` is null when the usage fetch fails or the login has
  no plan. The report has no reset date. The text carries it, on a line that
  reads `Spend limit: $81.94 / $800.00 spent - 10% used - resets Dec 1
  (Region/City)` (the /usage screen draws it as a bar, `10% used`, and
  `$81.94 / $800.00 spent - Resets Dec 1 (Region/City)` on three lines;
  llmon reads either). The layout of the printed line is taken from the strings
  of the binary and the screen of a real account, not from a captured run, so
  `parse_credits_text` accepts the pieces in any order on neighbouring lines.
  The date has no clock: it is the start of that day in local time.
- An account without a subscription login prints neither; llmon reports "no
  usage report or limits" and tries again at the next interval.
- `/status` does not run in print mode ("isn't available in this
  environment").

llmon uses it only while the S5 snapshot is stale (older than 15 minutes) and
at most every `claude_usage_poll_secs` (default 600, floor 300).

## S5. Status-line input (documented by Claude Code)

Claude Code pipes a JSON object to the `statusLine.command` on stdin. The
relevant part:

```
"rate_limits": {           // optional: subscribers, after first API response
  "five_hour":  { "used_percentage": number, "resets_at": number },
  "seven_day":  { "used_percentage": number, "resets_at": number },
  "spend_limit":{ "used_percentage": number, "resets_at": number }  // gateway only
}
```

`resets_at` is Unix epoch seconds; each window is present only while its
reset time has not passed. The same payload also carries model, session
cost, context-window usage, and `prompt_cache` health.

S5 needs no credentials, so it is the default source; S1 is opt-in and adds
per-model weekly limits, extra usage, and the by-surface breakdown. S6 fills
in for S5 when the snapshot is stale.

# Grok data source

Observed 2026-09 to 2026-11 with Grok CLI 1.0.13 (7 sessions, 19 turns). Field
names and types only; every example is synthetic. llmon reads these files and
never starts `grok`: its start-up refreshes credentials and deletes sessions
older than its `max_age_days`, so keep an archive of aggregates (llmon's
`llmon-archive.db` does).

- Layout: `~/.grok/sessions/<url-encoded cwd>/<session id>/` (`/` is `%2F`),
  with `summary.json`, `updates.jsonl`, `chat_history.jsonl`, `events.jsonl`,
  and more. Only `updates.jsonl` has usage. `prompt_history.jsonl` sits in the
  group directory. The owner of a session is `summary.json` `info.cwd` (the
  decoded group name is the fallback).
- `updates.jsonl` is one JSON object per line:
  `{"timestamp": <epoch seconds>, "method": ..., "params": {"update":
  {"sessionUpdate": "<type>", ...}}}`. Only two types matter:
  `turn_completed` (the spend of a turn, written once at its end, also when
  it was cancelled) and `subagent_finished` (`child_session_id`).
- `turn_completed.params.update.usage` is a delta per turn: `inputTokens`
  (cached reads included), `outputTokens` (reasoning included),
  `cachedReadTokens`, `cacheCreationTokens` (always 0 so far), `modelCalls`,
  `numTurns` (main-agent requests only), `apiDurationMs`, optional
  `costUsdTicks` and `usageIsIncomplete`, and `modelUsage.<model>` with the same
  fields. Models are named `grok-4.6-build` there and `grok-4.6` elsewhere.
- A parent turn includes the usage of the subagents that finished during it
  (`modelCalls` > `numTurns`), and every subagent is a full session in the same
  group directory with its own `updates.jsonl`. llmon takes the children's
  recorded totals (per model) off the parent turn, reading the child logs next
  to it by the ids of the `subagent_finished` records before the turn. A child
  whose log is gone stays in the parent's turn. The one parent turn seen
  (57 calls against 25 turns) matched: 224 recorded calls less 32 rolled up
  equalled the 192 assistant messages of all chat logs.
- Cost: `costUsdTicks` is 1e10 per USD. On 17 complete turns it equals
  `3400 * uncached input + 850 * cached input + 10200 * output` exactly, that
  is $0.34 / $0.085 / $1.02 per million tokens for `grok-4.6`; llmon's price
  table uses these inferred rates. A turn whose requests average over about
  200k prompt tokens was recorded at twice that, which the table cannot show.
  No list price exists on disk.
- Limits: none. Grok has no usage or limits command, and the status-line JSON
  has no rate limits.
- HISTORY: `summary.json` has `info.id` and `info.cwd`, `generated_title`
  (equal to `session_summary`), `created_at` (RFC 3339, nanoseconds),
  `current_model_id`, `agent_name`, and, when the folder is a repository,
  `head_branch`, `head_commit`, and `git_remotes`. `chat_history.jsonl` is one
  object per message with a `type`: `user` (`content` is a list of parts;
  Grok's own context has a `synthetic_reason`: `system_reminder`,
  `compaction_meta`; the person's turns have `prompt_index`), `assistant`
  (`content`, `tool_calls[]` with `id`, `name`, `arguments`, `model_id`),
  `tool_result`, `reasoning` (`encrypted_content`), and `system`. A parent
  lists its subagents as the directories of `subagents/<child id>/` (each with
  a `meta.json`); a child is a full session in the same group directory, so
  llmon attaches it to the session at the top of the chain.
- Resume: `grok -r <id>` (`--continue`, `--fork-session`).

# Antigravity data source

Observed 2026-11 with Antigravity CLI (`agy`) 1.5.3: 9 conversations, 377 model
calls. There is no published schema: the field numbers below come from
decoding the protobuf blobs and from the Go struct tags and enum descriptors in
the `agy` binary (read as text, never run). llmon only reads the files and
never starts `agy`: a start updates the program, rewrites the login, and
rebuilds the summaries database.

- Files: `~/.gemini/antigravity-cli/conversations/<id>.db`, one SQLite file per
  conversation (WAL mode; the newest rows can sit in `<id>.db-wal`, so llmon
  adds the log's size and time to the file's for change detection, and opens
  a file that has a log normally, read-only, and one without `immutable`, so
  that no `-wal` or `-shm` is created next to the user's data). Sub-agents are
  conversations of their own: sum all files. `conversation_summaries.db` has
  titles, workspaces, and parent links (HISTORY); its FTS tables hold prompt
  text and are never read.
- A model call is a row of `gen_metadata` (`data` is a protobuf with the
  prompt text in it; skip what is not needed). Its usage message is field
  `1/4`: `1` model enum (1417 = gemini-4-argon, 1318 = gemini-3.8-flash,
  1402 = claude-opus-5-5), `2` uncached input tokens, `3` output tokens
  (thinking included; `9` thinking and `10` response add up to it), `4` cache
  writes (never seen), `5` cache reads, `6` API provider (24 Gemini, 26 Claude
  on Vertex), `11` response id (the dedupe key). Input excludes the cache:
  the prompt is `2 + 5 + 4`. `1/11` and `1/12` are the time to first token and
  the streaming time (`{1 seconds, 2 nanos}`). No cost and no timestamp.
- Context checkpoints (the CLI asks the model to summarise the context) are not
  in `gen_metadata`: they are the `steps` of type 23, with the same usage
  message at `metadata` field `28/2` and no model enum (36% of the uncached
  input of the sample). The model of the call before it is used. Steps of
  type 15 (planner response) carry a copy of their call's usage at field `9`:
  not counted.
- Time: `steps.metadata` field `1/1` is the start (Unix seconds) of a step.
  A call is dated by the type 15 step whose link `20/3` (omitted when 0) is its
  `gen_metadata` index; a call without one takes its neighbour's, then the
  conversation's creation time (`trajectory_metadata_blob` field `2/1`).
  Steps of type 14 are the user's inputs (runs).
- Project: `trajectory_metadata_blob` (id `main`) field `7` is the workspace
  (`file:///...`).
- HISTORY (checked on real conversations of agy 1.5.x, structure only):
  - `conversation_summaries.db` (next to the `conversations/` folder), table
    `conversation_summaries`: `title` (generated; empty on sub-agents),
    `parent_conversation_id` and `nesting_depth` (1 for a sub-agent),
    `agent_name`, `workspace_uris`, `step_count`. `preview` held the first
    prompt in older versions and other text since, so it is only a fallback.
    Without the file, `trajectory_metadata_blob` fields `5` and `6` hold the
    parent's id (a main conversation's own).
  - `steps.step_payload` is the whole step: `1` type, `4` status (3 done, 5
    cleared, 6 canceled, 7 error; a cleared step keeps its text), `5` metadata,
    then one content field per type. The person's prompt is type 14 with
    `metadata` field `3` (source) 4 (user, explicit; 5 is the system); its text
    is `19/2`, or `19/3/1` on a cleared step. Injected context is type 101
    (`114/1`), never type 14. A reply is type 15 with text at `20/1`, thinking
    at `20/3`; most type 15 steps only call tools. A tool call is any other
    step with `metadata` field `4` (`4/2` the tool name); count the steps, not
    the planner's list, which a cleared step loses. Tool steps can be large
    (hundreds of KiB): never read their payloads for a count.
  - Resume: `agy --conversation <id>` (`agy -c` continues the latest).
- Quota: nothing is stored on disk. Antigravity's additional terms (section 6,
  read 2026-12-06; the page shows no date, and press reports say the section was
  rewritten on Dec 1) forbid using the entitlements or OAuth tokens of
  Antigravity in third-party software outside its runtime, modifying the
  runtime or using it as a raw model proxy, and pooling accounts. They allow the
  unmodified CLI through supported interfaces: headless mode (`agy -p`),
  hooks, plugins, and the other configuration. A violation can suspend the
  Antigravity access (with an appeal), not the Google account. So llmon calls
  no Google endpoint, reads no token file, and does not poll `agy -p
  "/usage"`: that is permitted use, but it is not documented for polling,
  forces a live quota refresh, and a start of `agy` updates the program and
  rewrites the login. The quota comes from the documented `statusLine` hook
  instead: `agy` runs `statusLine.command` (through `sh -c`, at most every
  300 ms, 5 s limit, disabled after 30 failures in a row, only in the TUI) and
  pipes a JSON object to it. Its `quota` object maps bucket ids to
  `remaining_fraction` or `remaining_amount`, `reset_time`, `reset_in_seconds`,
  and an optional `disabled`; the bucket ids are not documented (the example
  has `gemini-weekly`). The object also has the account's e-mail, the
  directory, the transcript path, and the conversation title: `llmon
  agy-statusline` keeps none of them.
  A capture of agy 1.5.25 (2026-12-07, plan "Google AI Pro", model "Gemini 4
  Neon (High)") has the buckets `gemini-5h`, `gemini-weekly`, `3p-5h`, and
  `3p-weekly` (third-party models), each with `remaining_fraction` (0-1),
  `reset_time` (RFC 3339), and `reset_in_seconds`. A bucket that was never used
  has fraction 1, `reset_time` 1970-01-01T00:00:00Z, and 0 seconds. The other
  top-level fields seen were `agent_state`, `context_window`, `conversation_id`,
  `conversation_title`, `cwd`, `cycle_mode`, `email`, `exceeds_200k_tokens`,
  `model`, `plan_tier`, `product`, `sandbox`, `session_id`, `terminal_width`,
  `transcript_path`, `vcs`, `version`, and `workspace`. No `disabled` or
  `remaining_amount` was seen. Family `gemini` is the main limit, the
  names end in `-5h` or `-weekly`, and anything else is shown under its own
  name once in use.
- Resume: `agy --conversation <id>`, `agy -c`.
