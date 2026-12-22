# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Repository state

llmon merges CoMon (Codex monitor) and ClaudeMon (Claude Code monitor) into
one TUI. The design, decisions, and phases are in `PLAN.md`; keep its
"last ported commit" markers current when porting.

The repo continues CoMon's git history: `master` is CoMon `c24855d` (comon
0.5.8) renamed to llmon 0.1.0 (binary `llmon`, `~/.llmon`, `LLMON_HOME`,
`llmon.db`). Usage, session history, and the limit sources support Codex and
Claude Code. The USAGE screen has Combined, Codex, and Claude views; the other
screens are still Codex-only (see `PLAN.md`).

`_handoff/sources/` is gitignored and holds read-only reference trees, each
with its own git repo:

- `CoMon/` - the original comon (upstream github.com/ssh4net/CoMon).
- `claudeMon/` - Claude Code monitor forked from CoMon 0.5.5 (`1f94a82`); the
  source for porting Claude support. Its `PLAN.md` and `docs/sources.md`
  describe Claude Code's transcript format and limit sources.

Never commit anything from `_handoff`. `.gitignore` also excludes `/internal`
(audit scripts), `/temp`, `/dist`, and `/dist_*`. `.codex/` is the
maintainer's Codex project config.

## Commands

```bash
cargo build --release
cargo test
cargo test <name_substring>                  # run matching tests only
cargo clippy --all-targets -- -D warnings    # must stay clean (CI)
cargo fmt --check                            # rustfmt-clean (CI); run cargo fmt after edits
bash scripts/check-ascii.sh                  # ASCII guard over tracked files (CI)
bash scripts/check-ascii.sh --staged         # staged files; scripts/install-pre-commit-hook.sh
```

CI (`.github/workflows/`) runs the ASCII check, plus rustfmt, clippy, and tests on
Linux, macOS, and Windows, on the latest stable toolchain: a newer clippy can
fail CI on code that passes locally, so check with the same one (`rustup
toolchain install stable`, or `cargo +<version> clippy --locked --all-targets
-- -D warnings`). Run the binary against a scratch state dir with
`LLMON_HOME=<dir> cargo run` to avoid touching `~/.llmon`.

Requirements: Rust 1.88+ and a C compiler (`rusqlite` builds bundled SQLite).
Portable Linux builds (`--musl`) also need `musl-tools`
(`x86_64-linux-musl-gcc`); `rustup target add` alone is not enough.
Packaging: `scripts/package-prebuilt.sh [--musl|--gnu]`,
`scripts/package-macos.sh` (signing values from env only),
`scripts/install-user.sh` / `install-user.ps1`.

## Architecture

Single binary crate: tokio + ratatui/crossterm + rusqlite. ClaudeMon has the
same layout; differences are noted per module.

- `main.rs` - clap args and `UserConfig` (`config.json` in the app home, with
  a `schema_version` field, auto-created on first run). Precedence: CLI flags,
  then `config.json`, then built-in defaults. Resolves the app home
  (`~/.llmon`, `LLMON_HOME`, `--llmon-home`), then calls `app::run`.
- `app/mod.rs` - event loop. `run_inner` creates bounded mpsc channels (input
  events, `AppEvent`, and capacity-1 refresh triggers per worker) plus a
  `watch` shutdown channel. It spawns workers for the usage scan, live limits,
  and history catalog. Workers do blocking I/O in `spawn_blocking` and send
  `AppEvent`s back. `AppState` holds all UI state. Key events map to per-screen
  command enums (`UsageCommand`, `ActivityCommand`, ...). Each frame the renderer
  registers `UiHitTarget` rects, and mouse clicks resolve against them to a
  `UiClickAction`. UI preferences persist in `state.json`, including the
  USAGE view (`HarnessView`, key `h`) and one color theme per harness
  (`HarnessThemes`). A harness's chart uses its own theme; the rest of the
  screen uses the theme of `AppState::focused_harness` (the single view's
  harness, the harness selected in the combined view (`usage_focus`, key `x`
  or a click on its chart or cards; their outlines take its color), or Codex
  on the other screens), and the swatches and `c` edit that theme. The usage worker scans every harness
  each refresh and sends `UsageUpdated(harness, snapshot)`; a separate worker
  polls the Claude limits (status-line snapshot every 10 s, or OAuth at most
  once a minute).
- `harness.rs` - `Harness` enum (Codex, Claude, Antigravity, Grok) with the
  stable `key()` used in the cache and config. Per-harness behavior is
  dispatched with `match`, not trait objects. `HarnessPage` says which
  harnesses a screen shows: `All` (the main page, the default; key `0`), and
  the pairs `First` (Codex and Claude) and `Second` (Antigravity and Grok), keys
  `1` / `2`, F3 steps through them (`AppState::harness_page`,
  `set_harness_page`, `HarnessPage::slice`). A page's combined view shows its
  harnesses side by side: a pair as two panels of a six-card row
  (`render_combined_usage`), `All` as a 2 x 2 grid of three-card rows with a
  chart each (`render_all_usage`, left column Codex over Claude, right column
  Antigravity over Grok), and each harness also has its own full layout
  (`HarnessView`, key `h`: `next` cycles combined and the page's harnesses,
  `on_page` keeps the harness, or its position in the pair when the other pair
  is chosen: `Harness::on_page`). APISTAT and LIMITS exist on the pages that
  have Codex (`page_has_screen`). Switching between the pairs must not move
  anything on the USAGE screen: the controls line is sized by Codex's reset
  summary on every page, and `usage_card_row_heights` takes the taller of a
  harness and the one in the same position on the other pair (tests
  `the_cards_are_at_the_same_level_on_both_pages`). Tests start on the pair
  `First` (`AppState::for_tests`), the app on `All`.
- `providers/<harness>/` - everything specific to one CLI: home resolution,
  log parser and its `ParserState`, session owner resolution, history
  summary/detail parsing (`history.rs`), and (Codex) fork replay baselines. Shared code reaches it through
  `HarnessParserState` / `HarnessParsePlan` in `usage/`.
- `ui/` - `ui::render(frame, &mut AppState)` and all drawing. Most of it lives
  in `ui/mod.rs`; the MODELS and COST screens are `ui/models.rs` and
  `ui/cost.rs`. They read every selected harness's snapshot
  (`view_snapshots`) and the per-model daily series (`model_daily`,
  `project_model_daily`), over a `DayRange` (`range_days`). ACTIVITY follows
  the same switch; its combined view merges the harnesses' project rows
  (`usage::merge_project_activity`) and leaves out the cards. The USAGE
  cards, chart, and top models draw a `UsagePanel` (harness + snapshot, kept
  as `Arc` so the chart can borrow the state mutably). Per-harness parts
  dispatch on `panel.harness`: the LIMITS card (one card for both: Claude
  limits are converted to the Codex App Server shape by
  `claude_limits_as_codex` and drawn through `LimitsCardInput`, with extra
  usage in place of credits) and the token
  columns (3 for Codex, 4 for Claude). In the horizontal chart the token
  heading is drawn in the top border with each label over its column
  (`horizontal_chart_layout` computes the geometry before the frame is
  drawn; `render_token_heading` draws it). Narrow charts use the short
  labels, then drop the TOKENS prefix, and shorten the left title rather
  than cut it mid-word. A chart draws the MODELS line of its harness as its
  last row inside the border (`UsageChartInput::models_footer`), so it does not
  scroll with the periods. The color swatches are at the right end of the
  row under the controls line, on the row of the reset summary
  (`render_theme_swatches`; the summary wraps in what `theme_swatches_reserve`
  leaves, and `usage_controls_height` is the same with or without a summary,
  which APISTAT matches). The combined view stacks two labeled
  panels' card groups (one row each), then draws both charts in equal-width
  halves from `aligned_usage_days`, so the days line up and one scroll offset
  drives both. Each card group puts three cards in each of the same halves
  (`six_card_columns`), so its middle gap lines up with the chart divider.
  To see a layout without a terminal, run
  `LLMON_RENDER_DUMP_DIR=<dir> cargo test render_dump -- --ignored`: it
  renders screens from synthetic data to text files (`AppState::for_tests()`).
- `usage/` - the shared scanner: log discovery, scan planning, and the SQLite scan
  cache (`llmon.db`). The cache stores per-file byte offsets and parser state
  so a refresh resumes mid-file. `ScanLimits` bounds each refresh by file
  count, bytes, line size, and time. Parsers leave a partial last line (a
  record still being written) for the next refresh, until the log has been
  unchanged for 10 minutes (`unterminated_tail_is_final`): such a tail was
  cut off, often by a crash that left NUL padding, so it is read once (and
  skipped if it is not valid JSON) instead of keeping the file pending. Rows are keyed by `(harness, file_path)`. Each harness has
  its own cache schema version (for example `CODEX_CACHE_SCHEMA_VERSION`);
  bump it whenever that parser or its cached aggregates change meaning, and
  only that harness's rows are rebuilt. `SCAN_CACHE_DB_LAYOUT_VERSION` covers
  the table layout. Entry point: `compute_snapshot` -> `LocalUsageSnapshot`.
  `--dump-usage` (hidden; `--harness claude` for Claude Code) prints every
  snapshot aggregate as JSON; compare it before and after refactors against a
  frozen copy of real logs, including a run with a tiny
  `--scan-time-budget-ms` repeated until nothing is pending, which exercises
  resuming files mid-way.
  `usage/archive.rs` keeps the aggregates of logs that were deleted or moved
  away (`llmon-archive.db`, next to `llmon.db`). That file is durable data:
  cache schema changes and `--rebuild-cache-on-start` never touch it, and its
  JSON columns (serde formats of `DailyTotals` / `TokenBreakdown`) may only
  gain `#[serde(default)]` fields without an archive layout migration.
- `read/` - the session history screen. `scan.rs` holds the shared catalog
  types and `build_catalog(harness, dir)`, which groups sessions by project and
  nests subagents under the session that started them (`split_by_parent`,
  with a per-harness way to find the parent: Claude's `subagents/` folder,
  Grok's `subagents/<child>/` directories, Antigravity's summaries); a session
  is one `.jsonl` (Codex, Claude), the `updates.jsonl` of a Grok session
  directory, or an Antigravity `.db` (`is_session_file`); record parsing is in
  `providers/<harness>/history.rs`. The app builds one catalog from every
  harness (`read::build_catalogs` over `Config::history_sources`,
  `merge_catalogs` regroups the sessions by cwd), and the browser filters it
  to the selected view (`BrowserState::set_harness_filter`, `filter_catalog`). `--dump-history` (hidden) prints the
  catalog as JSON for regression checks. `catalog.rs` links sessions to
  repositories from structured tool-call arguments only (Codex function calls,
  Claude `tool_use` blocks), never from prose or tool output. `catalog.rs` does
  Strict/Deep/Full discovery. Deep and Full crawl only the roots listed in
  `history_project_roots`, and only after the user confirms. `tui.rs` holds
  the browser state. Its project detail adds up a project's models (all
  time) from `project_model_daily` of the snapshots of the machine scope
  (`ProjectUsageSource`), while its token totals still come from this
  machine's `project_usage`.
- Live limits feed `AccountRateLimits`:
  - `providers/codex/rpc.rs` spawns Codex App Server and calls
    `account/rateLimits/read` over stdio JSON-RPC, with line-size,
    pending-request, and timeout caps.
  - `providers/claude/limits/statusline.rs` is the `llmon statusline [--wrap]`
    subcommand. It writes `limits.json` atomically, must always exit 0, and
    must never break Claude Code's status line.
  - `providers/claude/limits/usage_cmd.rs` is the fallback of the status
    line: while its snapshot is older than `STALE_SNAPSHOT_SECS`, the limits
    worker (`Fallback::tick`, at most once per `claude_usage_poll_secs`)
    runs `claude -p /usage --output-format json --verbose
    --no-session-persistence --safe-mode` and reads the structured
    `usage_report` (`--verbose` is needed: with the user's `verbose` setting
    off, the output is only the text, and a build that prints no report even
    so gets its `Current session` / `Current week` lines read, `parse_text`;
    an account with usage credits and no meters has an empty `limits[]`,
    and its `extra_usage` (cents) plus the `Spend limit: ... spent` line,
    which alone has the reset date, are the reading, drawn as the Codex
    monthly card),
    and it stops while the snapshot is fresh. The `claude` process is
    cancelled on quit (`fetch` takes a cancel flag), and the call must keep
    `--no-session-persistence`, or every poll leaves a transcript that the
    usage scan counts.
  - `providers/claude/limits/oauth.rs` reads an undocumented endpoint
    (field notes in `docs/sources.md`). It is opt-in, and the token is read
    per request and never stored or refreshed.
  - The Claude types (`providers::claude::limits::AccountRateLimits`) are
    separate from the Codex App Server types until the UI unifies them.
    `--dump-limits --claude-limits <statusline|oauth>` (hidden) prints them.
- `sync/` - distributed mode (opt-in, off unless `sync.dir` or `--sync-dir`
  is set): llmon instances exchange usage, projects, and sessions through a
  shared folder, one `llmon-sync-<machine id>.json` per machine. No server and
  no listening port; the folder is the only channel. With a passphrase
  (`LLMON_SYNC_PASSPHRASE`, or the `sync.key` file `llmon sync passphrase`
  writes into the llmon home, `sync/passphrase.rs`) the files are encrypted
  (`sync/crypto.rs`: Argon2id with a fixed public salt, then ChaCha20-Poly1305
  with an HKDF key per file) and named by the machine id alone; a PC reads
  only the form it writes, and removes its own file of the other form after
  each publish. Changing the KDF cost or salt, or the
  file layout, breaks every PC that has not updated, so the pinned tests in
  `crypto.rs` must stay. The key is llmon's own secret, not another tool's
  credential, and is the only secret llmon stores (never in `config.json`).
  Setting, replacing, or removing a stored key asks `[y/N]` first (`--force`
  skips it; without a terminal it is required), because only the derived key
  is kept and it cannot be shown again.
  The usage part is the per-project sum of the two maps the scan cache keeps
  per log file (`usage::ExportGroup`, built by `compute_snapshot_with` when
  `SyncOptions::export` is set), so it needs no new aggregation. The export
  must come from local data only, never from merged peer data, or machines
  echo each other's totals. Prompt text stays local: session titles are
  exported only with `sync.share_titles`, and repository URLs lose their
  credentials (`strip_url_credentials`). The publisher is a task fed by a
  `watch` channel (`SyncState`, `queue_sync_publish`); a missing folder is an
  error, never created. A second task polls the folder (`read_peers`, with a
  `PeerCache` so an unchanged file is not parsed again). Files from peers are
  untrusted input: `load_peer_file` bounds their size and `sanitize_file`
  cleans every string and number that is shown or summed. Merging needs no
  rescan: in distributed mode a local snapshot keeps its `SnapshotParts`, and
  `refresh_merged_usage` builds each harness's "all PCs" snapshot from them
  plus the peers' `RemoteUsage` (cheap, on the event loop). Screens read
  snapshots through `AppState::usage_snapshot`, which applies the machine
  scope (`m`: all PCs, this PC, or `MachineScope::Peer` for one other machine,
  whose snapshot `refresh_merged_usage` builds from that machine's file alone
  with `SnapshotParts::build_remote_only`; a `Peer` scope without a snapshot
  shows nothing, never this machine's usage). The peers' sessions become
  `SessionSummary` values with `remote: Some(RemoteSession)` and a `sync://`
  key as their path (`sync::remote_sessions`); the HISTORY browser merges them
  with its local catalog (`with_remote_sessions`, the local copy wins for a
  session both report; a `Peer` scope lists that machine's sessions alone,
  `BrowserState::set_remote_view`'s `hide_local`) and never loads a log for
  them. `BrowserState::strict_catalog` stays
  local-only, because the publisher exports it.
- `locale.rs` - Classic, System Compact, and System Full number/date
  formatting (`DisplayFormatter`). It reads the OS locale through `libc` or
  `windows-sys`.
- `storage.rs` - private-file helpers: `0700` dirs, `0600` files, atomic
  writes, and refusal of symlinks and special files. Every file the app writes
  goes through these helpers; the sync file is the one exception, because a
  shared folder has permissions of its own (`write_shared_file_atomic`).
- `pricing.rs` - built-in price tables per harness (USD per million tokens,
  dated `*_PRICES_UPDATED`; check them against the official pages when you
  change them), plus `pricing.<harness>` overrides from `config.json`.
  Claude: Anthropic list prices with TTL-specific cache writes. Codex:
  OpenAI API prices, which equal the Codex credit rate card at
  `CODEX_USD_PER_CREDIT`. Lookup: exact id, id without a date, then the
  longest table id the model continues with a `-` (family pricing, shown on
  the COST screen).

**Project identity.** A session belongs to the cwd recorded in its own log
records (`session_cwd_identity`, `resolve_session_owner`). Never derive it
from filesystem `.git` walks, Claude's lossy project-directory slug, or paths
that tools touched. See `history_refactoring.md` for why.

## Data-source gotchas

- **Codex:** logs are `CODEX_HOME/sessions/**/*.jsonl`. `session_meta.cwd`
  owns the session. `thread_settings_applied.cwd` is mutable resume metadata,
  not ownership.
- **Claude Code:** logs are `<claude-dir>/projects/<slug>/<session>.jsonl`
  plus `<session>/subagents/*.jsonl`. One API response is written as several
  lines that repeat the usage, so dedupe by `(message.id, requestId)`.
  Without that, totals come out 2-3x too high. An early line can carry a
  lower `output_tokens` than a later one, so a response counts the largest
  value of each field. Skip `message.model == "<synthetic>"`.
  `usage.input_tokens` is only the uncached input after the last cache
  breakpoint (API prompt-caching docs: total input = `input_tokens +
  cache_creation_input_tokens + cache_read_input_tokens`). Claude Code caches
  almost every prompt, so it is a few tokens per request.
- **Grok:** sessions are `~/.grok/sessions/<url-encoded cwd>/<id>/`; only
  `updates.jsonl` has usage, in `turn_completed` records (a delta per turn,
  `inputTokens` includes cached reads). A parent turn also contains the usage
  of the subagents that finished during it, and those have their own logs, so
  `providers/grok/usage.rs` takes the children's recorded totals off it. Grok
  prunes old sessions and rewrites credentials when it starts, so llmon (and
  any research) only reads the files and never runs `grok` or `agy`.
  Field notes: `docs/sources.md`.
- **Antigravity (`agy`):** conversations are SQLite files of protobuf blobs
  (`providers/antigravity/proto.rs` reads them by field number, tolerantly).
  A call is a `gen_metadata` row (usage at `1/4`) or a type 23 checkpoint step
  (`28/2`); type 15 steps repeat their call's usage and are never counted.
  Input excludes the cache. A changed file is read again in full; its `-wal`
  counts in the candidate's size and time. The scan opens files read-only and
  never starts `agy`. Its quota comes only from the documented `statusLine`
  hook (`llmon agy-statusline`, `providers/antigravity/statusline.rs`), which
  makes no request of its own. Never call a Google endpoint, read the
  Antigravity token file, or run `agy` on a timer: its terms (section 6) forbid
  using its tokens in third-party software, and automated use risks the
  account. Check the live terms before adding anything that talks to `agy` or
  Google. Field notes: `docs/sources.md`.
- Neither format is documented. Parsers must tolerate changes and ignore
  unknown record types.
- Token columns differ between the two; INPUT includes cached input in both:
  - Codex (as in CoMon): INPUT / NON-CACHED / OUTPUT.
  - Claude: INPUT / CACHE-WRITE / CACHE-READ / OUTPUT. ClaudeMon's INPUT
    excluded cache (the raw `input_tokens`); llmon shows total input, so the
    two harnesses' INPUT columns mean the same thing.

## Rules inherited from the reference projects

- All repository text (code, comments, docs, commits) is English and
  ASCII-only. `check-ascii.sh` enforces this.
- Tests use synthetic fixtures only. Never commit real transcripts, prompts,
  session ids, tokens, local paths, user names, or real project names, in
  fixtures, docs, or configs. Use placeholders such as `/home/user/...`.
  Screenshots must come from synthetic data.
- Persist only metadata and aggregates, never prompt or completion text.
- Read credentials only in an explicit opt-in mode. Never store, log, or
  refresh them. Admin API keys come from environment variables only.
- Unit tests live in a `#[cfg(test)] mod tests` at the bottom of each module.

## Commits

- Local commits only; never push or add remotes.
- Use the maintainer's git identity. No `Co-Authored-By` lines; the only
  trailer is `Assisted-by: <model name>` after the body, naming the model
  that wrote the change (for example `Assisted-by: Claude Sonnet 5.5`). Do not
  ask the maintainer which name to use.
- One logical change per commit, with a meaningful summary line and body.
- Every commit bumps the patch version (0.5.1, 0.5.2, ...) in `Cargo.toml`
  and the `llmon` entry of `Cargo.lock`, and adds a line for it to
  `CHANGELOG.md` under a heading with the new version.
