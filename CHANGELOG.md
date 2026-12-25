# Changelog

All notable changes to this project are documented in this file.

## 0.5.31

- HISTORY: every project names the harnesses that worked in it. The project
  list ends each row with colored tags (`CODEX CLAUDE AGY GROK`, or two
  letters, `CX CL AG GK`, when the list is narrow), the project detail has a
  `HARNESSES` line with the number of sessions of each, and the sessions and
  the RECENT list carry the same tag (they showed the lowercase id, which did
  not line up: `antigravity` against `grok`). The tags use each harness's
  color theme, the selected row keeps the highlight's colors, and a view of
  one harness leaves them out.

## 0.5.30

- HISTORY: Antigravity and Grok sessions are listed. They were not: the
  catalog only read `.jsonl` files, and both readers were stubs, so those
  projects were missing from HISTORY (their usage was already in ACTIVITY and
  COST). A Grok session is its directory (title, folder, start, model, and
  branch from `summary.json`; turns, replies, tool calls, and thinking from
  `chat_history.jsonl`; tokens from `updates.jsonl`), and an Antigravity
  session is its conversation file (title and sub-agent links from
  `conversation_summaries.db`, the model, workspace, and start from the
  conversation, the person's prompts, replies, thinking, and tool calls from
  its steps, tokens from the usage scan). Context that the tool injects itself
  is not listed as a turn. Sub-agents are nested under the session that
  started them, to any depth (a loop of parents lists each one alone), as for
  Claude Code. Files are only read; llmon still never starts `grok` or `agy`.
- HISTORY: the resume command of an Antigravity session is
  `agy --conversation <id>` (it showed `--resume`, which `agy` does not have).
- Deep and Full project discovery no longer reads Antigravity conversations
  line by line (they are databases, and no tool-call evidence is read for
  Antigravity or Grok yet), and they no longer use up the pass's byte budget.

## 0.5.29

- COST: the Codex price table follows the credit rate card of 2026-12-14
  (learn.chatgpt.com/docs/pricing, "Credits per 1M tokens", at $0.04 a credit
  as before). Added `gpt-6.3-astra` and `gpt-6.2-astra` ($8 / $0.40 / $40 per
  1M tokens for uncached input, cached input, and output), `gpt-6.2-sol` ($2 /
  $0.10 / $10), and `gpt-6.1-terra` ($1 / $0.05 / $5): they were unpriced, and
  in a recent Codex log they were about three quarters of the tokens. Updated
  `gpt-5.6-sol` and `gpt-daybreak-blue` (the card's Daybreak Blue uses the
  GPT-5.6 Sol rates) from $4 / $0.40 / $20 to $5 / $0.50 / $30: the promotion
  of purchased credits ended in November. The other rows already matched the
  card. Fast and Ultrafast requests are charged at 2x to 8x of these rates on
  the card; the logs do not say which tier a request used, so they stay at the
  standard rate. A test checks every row against the card.
- No change was needed for the token counts or the limits: the token events of
  Codex 0.177 still add up (`total_tokens` is input plus output, the new
  `cache_write_input_tokens` is always 0), and the limits come from the app
  server's `account/rateLimits/read`, read by field name.

## 0.5.28

- USAGE: the color swatches are at the top right, aligned to the right end of
  the controls line, on the same row as the LIMIT RESETS summary (without the
  COLOR label and without a row of their own: that row is the one the reset
  summary always had, with its spacer). The summary wraps in the room they
  leave, they are left out on a terminal narrower than 80 columns, and the
  row (swatches and a spacer) is there with or without a reset summary, so the
  cards are at the same level either way. APISTAT keeps the same height.

## 0.5.27

- USAGE: the color swatches (the chart fill toggle `#` and one swatch per
  theme) moved from the end of the MODELS line to a row of their own at the
  top left, directly under the controls line (VIEW, GRAPH, ZONE, STYLE, ...),
  with a COLOR label that starts under the W of WORKSPACE. They work as before:
  a click sets the theme of the selected tool. The controls area is one row
  taller on USAGE, and APISTAT keeps that row empty so the cards of the two
  screens stay at the same level.

## 0.5.26

- USAGE: the MODELS line (the range switch and the top models) is now the last
  row inside each chart box instead of a strip under it, in every layout (the
  ALL page, the pairs, and a single tool). It stays where it is when the
  periods scroll: the days scroll in the rows above it, and the scrollbar
  stops before it. The charts that gave up the three rows of the strip get
  them back, less the one row of the line.

## 0.5.25

- A main page with all four tools: ALL. Its combined view is a 2 x 2 grid,
  Codex over Claude on the left and Antigravity over Grok on the right. Each
  cell is a row of three cards (LIMITS, TODAY, CACHE_HIT_RATE; the 7-day,
  30-day, and peak-day cards are left out) with a chart of that tool under it
  and its top models, and the four charts show the same days in the same rows
  and scroll together. Click a cell or press `x` to select a tool (its theme is
  the one `c` edits). The pills in the header are now `ALL 1 2`, then COMBINED
  and the tools of the page; `h` cycles the combined view and each tool's own
  full layout, MODELS, COST, ACTIVITY, and HISTORY show the four tools too, and
  APISTAT and LIMITS are on every page that has Codex. Keys: `0` ALL, `1` and
  `2` the pages of two (Codex and Claude, Antigravity and Grok), F3 steps
  through them. The app starts on ALL (a saved page is kept).
- The HISTORY header reserved too little room for the harness pills since 0.5.18
  (the page pills were cut off); it now reserves what they need.

## 0.5.24

- The Antigravity LIMITS card shows the quota from `llmon agy-statusline`
  (the status-line capture of 0.5.23). A real capture (agy 1.5.25, Google AI
  Pro) has four buckets: `gemini-5h`, `gemini-weekly`, and `3p-5h` and
  `3p-weekly` for the third-party models. The `gemini` buckets are the 5h and
  weekly limits of the card (share used and left, reset time, the weekly pace
  colors and gauge), the plan is where the credits are, and a `3p` bucket
  appears as an extra line once it is in use: an unused one has a reset time
  of 1970 and a reset in 0 seconds, which means no window is running. Windows
  whose reset has passed lose their percentage. An old reading says "Status
  line 2h00m ago" (agy runs the command only while it is in use), and before
  the first run the card says how to set it up. The file is read every 10
  seconds; nothing is sent to Google and `agy` is never started.
- The card's line counter keeps the width of a run of spaces, as the card draws
  it: a padded line like `Plan:     Google AI Pro` that wraps took one row in
  the count and two on screen, so the gauge was drawn over its second row.

## 0.5.23

- `llmon agy-statusline`: the first step to the Antigravity quota. Set
  `statusLine.command` in `~/.gemini/antigravity-cli/settings.json` to it (a
  documented setting; `--wrap "<your command>"` keeps an existing status line).
  `agy` then runs it with its status-line JSON, which has the `quota` buckets
  (share left, reset time), and llmon records a sanitized copy in
  `<llmon home>/agy-statusline.json` and prints a short line (model, context
  used, share left per bucket). It makes no request of its own: llmon never
  calls Google, never starts `agy`, and never reads its credentials, because
  Antigravity's terms (section 6) forbid using its tokens in third-party
  software. The e-mail, directory, transcript path, and conversation title in
  the payload are not kept (the other fields are recorded by name only), the
  file is private (0600) and written only when something changed or after 30
  seconds, and bad input still prints a line and exits 0. This version only
  records: the real bucket names are not documented, so the LIMITS card of
  Antigravity follows once a real capture shows them.

## 0.5.22

- Fix the failing CI (Rust workflow): the newer clippy of the stable toolchain
  (1.100) reports `unnecessary_sort_by` for the two newest-file-first sorts in
  `sync/mod.rs`, and stopped every run before its tests. They use
  `sort_by_key` with `Reverse` now (same order). Also for Windows: the SQLite
  URI of an Antigravity file has forward slashes and `/C:/` before a drive,
  and the tests of the Grok and Antigravity owners no longer expect a Unix
  path to be absolute there.

## 0.5.21

- The two pages no longer jump: the cards of page 2 are drawn at the same
  level as those of page 1. Page 1 keeps a line for Codex's limit reset
  summary that page 2 had dropped, and the cards of page 2 were shorter (a
  limits card that only says "Not available"). The controls line is now the
  same on both pages (only page 1 fills it), and each card row takes the
  height of the taller of the two harnesses in the same position, so the
  rows and the charts under them stay where they are when `1` / `2` is
  pressed. The LIMITS title of Antigravity is "AGY LIMITS" when the card is
  too narrow for the whole name.

## 0.5.20

- Antigravity usage. Page 2 now reads the Antigravity CLI's conversations
  (`~/.gemini/antigravity-cli/conversations/*.db`, `--antigravity-dir`):
  tokens per day, model, and project, runs (the user's inputs), and the time
  the calls took, from the per-call usage inside each conversation's SQLite
  file (protobuf, decoded by field number). The context checkpoints that the
  CLI asks the model for are counted too (about a third of the input in the
  sample). The files are opened read-only, and a live conversation's
  write-ahead log is read with it; one without a log is opened `immutable`, so
  nothing is created next to the user's data. A changed conversation is read
  again in full. llmon never starts `agy`. No prices yet (the models are
  listed unpriced), no quota, and HISTORY for Antigravity comes later.

## 0.5.19

- Grok usage. Page 2 now reads the Grok CLI's sessions (`~/.grok/sessions`,
  `$GROK_HOME`, `--grok-dir`): tokens per day, model, and project, runs, and
  API time, from the `turn_completed` records of each session's
  `updates.jsonl` (one record per turn, resumed incrementally like the other
  logs). Input is split into uncached input and cache reads. A subagent's
  usage is in both the parent's turn and its own log, so the children's
  recorded totals are taken off the parent's turn. The model names lose Grok's
  `-build` suffix. COST uses rates fitted to the costs Grok recorded
  (`grok-4.6`: $0.34 uncached, $0.085 cached, $1.02 output per million
  tokens); turns of more than about 200k prompt tokens per request were
  recorded at twice that and are priced at the normal rate. Grok shows no
  limits. HISTORY for Grok comes in a later version.

## 0.5.18

- A second page of screens for more tools. Keys `1` and `2` (or F3, or the 1
  and 2 pills in the header) switch between page 1 (Codex and Claude Code, as
  before) and page 2 (Antigravity and Grok). Page 2 has the same USAGE,
  MODELS, COST, ACTIVITY, and HISTORY screens and its own COMBINED / left /
  right view switch (`h`); APISTAT and LIMITS, which are Codex account
  screens, are only on page 1. The page, the view, and the theme of each tool
  are remembered. The two tools are found by their folders
  (`~/.gemini/antigravity-cli`, `$GROK_HOME` or `~/.grok`; `--antigravity-dir`,
  `--grok-dir`) and have no data yet: this version is the framework, and their
  logs are read in the next ones.
- A LIMITS card that only has a message (not available, loading) no longer has
  the empty gauge drawn over its first line.

## 0.5.17

- Claude limits: an account with usage credits and no 5-hour or weekly meters
  now shows its credits instead of "poll failed". `claude -p /usage` reports
  such an account with an empty `limits[]` and only `extra_usage` (amounts in
  cents); llmon took that for an error and dropped the credits. The CLAUDE
  LIMITS card now shows them like the Codex monthly limit: the share left, the
  credits spent of the limit with its currency, the date the month starts
  over, and the monthly gauge, without the empty "Weekly" and "5h limit"
  lines. The spend and its reset date are also read from the text of the
  command (`Spend limit: $81.94 / $800.00 spent ... resets Dec 1`), which is
  the only source of the date and covers a build whose report has no
  `rate_limits`. Last month's spend is forgotten once the reset passes. The
  OAuth source reads the same `extra_usage` amounts.

## 0.5.16

- HISTORY: the project detail has a MODELS block with the models the project
  used over all time, largest first, with tokens and share (up to eight, then
  a count of the rest). They are counted from the snapshots of the selected
  machine scope, so under ALL PCS they include other machines' usage of the
  same project path, and with one machine selected they are that machine's.
  The block says "indexing..." while the logs are still being scanned.

## 0.5.15

- Machine scope: besides ALL PCS and THIS PC, the header has a pill for each
  other machine in the sync folder, and `m` steps through all PCs, this PC, and
  each machine by name. One machine alone shows its usage, models, projects,
  and sessions on USAGE, MODELS, COST, ACTIVITY, and HISTORY, and none of this
  PC's. The choice is remembered; a machine whose file is gone is dropped from
  it. A machine in another time zone is counted by its UTC days, as in ALL PCS.

## 0.5.14

- USAGE: the TOP_MODELS label is now a MODELS switch with TODAY, 7D, 30D, and
  ALL (key `d`, or click). The models and their shares are counted over that
  range in the chart's zone (local or UTC), from the per-day model usage, so
  the other machines' usage is included under ALL PCS. The choice is
  remembered. On a narrow terminal the switch shows the current range, and a
  click selects the next. The default is 30D, as before.

## 0.5.13

- Docs: the commit trailer rule in `CLAUDE.md` is now
  `Assisted-by: <model name>`, the model that wrote the change.

## 0.5.12

- `llmon sync passphrase` now asks `[y/N]` before it replaces or removes a key
  that is already stored (the default is no), after `--generate` was run a
  second time by mistake and the old key, which cannot be shown again, was
  lost. Without a terminal, and with `--stdin`, it refuses unless `--force`
  is given. With no key stored nothing changes.

## 0.5.11

- Claude limits: the `claude -p /usage` fallback now passes `--verbose`.
  Without it, Claude Code prints the structured limits only when its own
  `verbose` setting is on; with the default setting the output was just the
  text, which 0.5.10 had to parse (reset times to the minute, no extra usage,
  no active limit). With `--verbose` llmon gets the full report on every
  setup. The text reader stays as a fallback.

## 0.5.10

- Claude limits: the `claude -p /usage` fallback now also works with Claude
  Code builds whose JSON output has no `usage_report` (seen on macOS): llmon
  reads the `Current session` and `Current week` lines of the text instead,
  in both date spellings (`Oct 21 at 8:20pm`, `Oct 21, 8:20pm`). The report
  is still preferred when it is there. The error for output with neither now
  says "no usage report or limits" and no longer claims the cause is the login.

## 0.5.9

- Claude limits: when the status-line snapshot is more than 15 minutes old
  (Claude Code has not run for a while, or the status line is not set up),
  llmon asks Claude Code for the limits with `claude -p /usage` at most every
  10 minutes, and stops as soon as the status line is live again. The call
  costs no tokens, leaves no transcript, skips your hooks and MCP servers
  (`--safe-mode`), and llmon still reads no credentials. The card says
  "Via claude /usage, 4m ago" and, if a poll fails, why. New `config.json`
  keys: `claude_usage_poll_secs` (default 600, at least 300, 0 turns it off)
  and `claude_bin`. The config schema is now 7.

## 0.5.8

- `llmon sync passphrase` sets the sync passphrase: it asks twice without
  echo, reads one line with `--stdin`, makes a random 125-bit one with
  `--generate`, or deletes the stored key with `--remove`. Only the key the
  passphrase derives is stored, as a private `sync.key` file in the llmon home.

## 0.5.7

- Distributed mode: the sync files can be encrypted. Set the same passphrase
  on every PC (`LLMON_SYNC_PASSPHRASE`, or a `sync.key` file in the llmon
  home) and each file is encrypted and authenticated (Argon2id, then
  ChaCha20-Poly1305) and named by the machine id alone, so a cloud folder
  shows only random bytes. A PC reads only the form it writes and removes its
  own file of the other form; the footer says what it skipped or could not
  decrypt.

## 0.5.6

- Distributed mode: COST gets a BY MACHINE panel (tokens, cost, share, OS, and
  the age of each machine's data, in yellow when older than a day). A machine
  in another time zone is counted by its UTC days, and the screen says so.

## 0.5.5

- Distributed mode, third part (opt-in): HISTORY lists the other machines'
  sessions, grouped by project with this machine's. Rows name their machine;
  the detail shows the machine, the project path there, the tokens, and the
  resume command to run on that machine. The project detail lists its
  machines and the other machines' sessions and tokens. `m` and the ALL PCS /
  THIS PC pills apply to HISTORY too.
- HISTORY: the project detail now totals the usage of every harness shown, not
  only Codex's, so Claude Code projects no longer read "NO DATA".

## 0.5.4

- Distributed mode, second part (opt-in): llmon reads the other machines'
  files from the sync folder and adds their usage to USAGE, MODELS, COST,
  and ACTIVITY. `ALL PCS (n)` / `THIS PC` pills in the header and the `m` key
  choose whose usage is shown. Other machines' files are validated and
  cleaned, and a bad one is reported in the footer instead of breaking
  anything. A machine with no log folder of one tool still shows the other
  machines' usage of it.

## 0.5.3

- Distributed mode, first part (opt-in): with a sync folder set (`sync.dir`
  in `config.json`, or `--sync-dir`), llmon writes this machine's usage per
  project and its sessions to `llmon-sync-<machine id>.json` there. Titles
  are not shared unless `sync.share_titles` is on. Nothing is read or written
  without a sync folder. Config schema 6 adds the `sync` section.

## 0.5.2

- LIMITS cards: the 5-hour line shows used / remaining, like the weekly
  line.

## 0.5.1

- COST: the BY PROJECT list has a selected row (Up/Down, the wheel, or a
  click) that highlights a project with its cost, and it scrolls through
  every project.

## 0.5.0

Codex and Claude Code in one monitor.

- Claude Code support, ported from ClaudeMon: token usage from the
  transcripts (each API response counted once, at its final usage), session
  history with subagent transcripts, and live limits from the
  `llmon statusline [--wrap]` subcommand or the opt-in OAuth endpoint
  (`--claude-limits`).
- Usage of logs that are deleted or moved away is kept in
  `llmon-archive.db`, for every harness.
- A COMBINED / CODEX / CLAUDE switch (`h`, or the header pills) on USAGE,
  MODELS, COST, ACTIVITY, and HISTORY. The combined USAGE view stacks both
  card groups and puts the Codex and Claude charts side by side on the same
  days.
- Each harness has its own color theme: select a chart or its cards (click,
  or `x`) and pick a swatch (or `c`).
- New MODELS screen (tokens per day per model) and COST screen (cost by
  day, model, and project) with built-in Codex and Claude price tables and
  `pricing` overrides in `config.json`.
- The Claude LIMITS card uses the Codex card layout, weekly limit first.
- The Claude INPUT column is total input, as for Codex; the token heading
  sits over its columns.
- A log whose last line was cut off (for example by a crash) no longer
  keeps indexing pending.

## 0.1.0

- Renamed comon to llmon, the start of the merge of comon (Codex) and
  ClaudeMon (Claude Code) into one monitor; see `PLAN.md`. Version reset to
  0.1.0.
- Renamed the binary, crate, state directory (`~/.llmon`, `LLMON_HOME`,
  `--llmon-home`), cache database (`llmon.db`), and install/package scripts.
  Existing `~/.comon` data is not read yet; a migration command is planned.
- Fixed the remaining clippy warnings and added a CI workflow that runs
  clippy and the tests on Linux, macOS, and Windows.

The entries below are from comon, llmon's predecessor.

## comon (unreleased)

- Fixed musl builds by requesting only the numeric and time locale categories
  used by CoMon instead of the unavailable musl `libc::LC_ALL_MASK` binding.
- Deep/Full History repository discovery is now opt-in: startup uses only the
  cached catalog, new configurations have no discovery roots, and `r`/`F5`
  presents the exact roots and limits for confirmation before a filesystem scan.
- Applied each Weekly pace warning style to the full limit line. Normal and
  Yellow use text colors; Orange and Red use white text on warning backgrounds.
- Aligned the Limits gauge with reset-anchored daily allowance warnings and
  retained matching filled-divider colors.
- Moved the reset action from the Limits card to the reset-credit summary, with
  a wrapped narrow-layout position, white summary text, and the
  same click and hover behavior.
- Added six persisted half-channel RGB accent themes and ordered all color
  swatches through a red-to-green-to-blue-to-red rainbow.
- Fixed project attribution to use recorded session context only: sandbox permissions, tool working directories, and referenced command paths cannot create project memberships or relink Session history. The v12 cache migration rebuilds derived usage from raw session logs.

## 0.5.8 - 2026-09-27

- Simplified the white reset-credit summary to `LIMIT RESETS: N available ...`.
- Weekly limits now show used / remaining percentages in full and compact views.
- Shortened the daily-usage tooltip to four lines, preserving daily allowance,
  carryover, reset countdown, and status-specific advice.

## 0.5.7 - 2026-09-24

- The weekly Limits gauge now matches the daily-allowance warning status:
  white, yellow, orange, or red, including unused allowance carried forward.
- Moved its marker to today's cumulative allowance instead of continuous
  elapsed-week pacing. Monthly gauges remain neutral white.

## 0.5.6 - 2026-09-24

- Added one cell of padding to both sides of the top information and control
  rows on every screen, including matching button hit areas and summary wrapping.

## 0.5.5 - 2026-09-24

- Split the Usage chart's total/non-cached token pair into three aligned columns:
  input, non-cached input, and output. Bar lengths still represent total tokens.

## 0.4.4 - 2026-07-26

- Placed APISTAT immediately after USAGE and aligned its header, live-limits card, server-total cards, and reset-credit summary with the Usage dashboard.
- Moved the Activity, Limits, and History header rows between one blank line above and below their status information.

## 0.4.3 - 2026-07-22

- Added a persisted `n` shortcut to cycle display formatting through Classic, System Compact, and System Full for numbers, dates, times, and calendar labels.
- Clarified token pair charts with the `TOKENS (TOTAL / NON-CACHED)` heading.
- Added compact `K/M/B/T` notation for large dashboard token values in System Compact mode, including values inside vertical chart bars. System Full keeps those values expanded, while Classic output remains unchanged.
- Added mouse controls for selecting the visible statistic, chart timeframe, chart orientation, screen, and display style.
- Restored compact one-line control strips on the Usage and Activity screens and highlighted the padded group labels with the chart's darker cyan.
- Removed duplicate shortcut hints from screen headers, leaving the complete shortcut reference in the footer and help overlay.
- Added clickable screen tabs to the outer title and matching framed View/Projects controls to the Activity screen.
- System Full now groups expanded integers with regular spaces while retaining system-localized dates, times, and decimals.
- Added a compact `STYLE CLASS/SCOMP/SFULL` selector after the Usage bar controls and a bottom-border Quit action with a safe Yes/No confirmation dialog; the `q` shortcut opens the same dialog.
- Added the current locale-aware date and time to the `TODAY` card border.
- Vertical chart values now compact only when an individual bar is too narrow, with an exact locale-aware value tooltip on mouse hover.
- Exit confirmation can be disabled from the quit dialog, persists in `state.json`, and can be re-enabled through the confirmed checkbox beside `QUIT`.

## 0.3.6 - 2026-06-05

- Added `--live-limits auto|on|off` so app-only installs can run without a live-limits spawn error.
- Added `--app-server-bin` for standalone Codex App Server executables.
- Added Windows auto-detection for common Codex App bundled App Server locations.
- Project activity token headers now show total/out-of-cache token pairs.
- Documented the musl C compiler requirement for portable Linux builds.

## 0.3.4 - 2026-04-24

- Fixed inflated usage totals from forked/subagent session logs by ignoring replayed parent-session token history while preserving new post-fork usage.
- Bumped the scan-cache schema to reparse stale forked-session cache rows.

## 0.3.3 - 2026-03-18

- Added a built-in Session history screen to the main `comon` TUI:
  - Project list grouped by session `cwd`
  - Session list with derived titles from user prompts
  - Session detail view with prompt previews, token counts, tool-call counts, and git metadata when present
- Added runtime screen switching:
  - `s` / `F2` now toggles between Usage and Session history without restarting the app
  - `r` / `F5` refreshes the active screen and rebuilds the sessions catalog on the Session history screen
- Added session-browser CLI options:
  - `--read` starts directly on the Session history screen
  - `--sessions-dir` overrides the scanned Codex sessions tree
  - `--print-sessions-dir` prints the effective sessions directory and exits
- Hardened startup behavior for session browsing:
  - Missing default `CODEX_HOME/sessions` now opens an empty Session history view instead of failing startup

## 0.3.2 - 2026-02-17

- Fixed workspace startup scoping:
  - `comon` without `--project` now always uses **All workspaces**, even when launched inside a repo.
  - A non-git `--project` now disables repo filtering, even if launch dir is inside a repo.
  - `--cwd` now only controls app-server launch directory and never changes usage scope.
  - `comon` no longer restores a stale last workspace filter when no workspace hint is detected.
- Hardened long-history backfill behavior:
  - `--full-scan --scan-time-budget-ms 0` now forces full reparse instead of trusting unchanged cache rows.
  - Full scan now ignores planner file/byte caps.
- Added regression tests for:
  - workspace selection precedence
  - full-scan stale-cache repair
  - append-only file resume via cached file offsets

## 0.3.0 - 2026-02-16

- Added incremental session parsing with persisted offsets and parser state in `comon.db`.
- Reduced restart regressions: unchanged files outside current scan plan now stay visible via cache.
- Added `--scan-time-budget-ms` for bounded per-refresh parse time (`0` disables budget).
- Added `--max-jsonl-line-kib` to cap parsed line size without hard-dropping large files.
- Added cache DB schema migration (`v1 -> v2`) for offset/parser-state fields.
- For historical backfill after copying older sessions, run once:
  - `comon --full-scan --scan-time-budget-ms 0`
