use crate::harness::{Harness, HarnessPage};
use crate::locale::{DisplayFormatter, DisplayStyle, SystemLocale};
use crate::providers::claude::limits::AccountRateLimits as ClaudeLimits;
use crate::providers::codex::rpc::{AccountRateLimits, AccountUsage, CodexRpc, ResetCreditOutcome};
use crate::read;
use crate::usage::{ChartRange, LocalUsageSnapshot, UsageMetric, UsageZone};
use anyhow::{anyhow, Context, Result};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Terminal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Stdout;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub struct Config {
    pub claude_dir: Option<std::path::PathBuf>,
    /// The Antigravity CLI and Grok CLI directories, when they exist.
    pub antigravity_dir: Option<std::path::PathBuf>,
    pub grok_dir: Option<std::path::PathBuf>,
    pub claude_limits_mode: ClaudeLimitsMode,
    /// The `claude` command the status-line fallback runs.
    pub claude_bin: String,
    /// How often the status-line fallback asks Claude Code for the limits
    /// while the snapshot is stale; `None` turns the fallback off.
    pub claude_usage_poll: Option<Duration>,
    pub codex_bin: Option<String>,
    pub app_server_bin: Option<std::path::PathBuf>,
    pub live_limits_mode: LiveLimitsMode,
    pub llmon_home: std::path::PathBuf,
    pub codex_home: std::path::PathBuf,
    /// Log directory of each harness for the HISTORY screen.
    pub(crate) history_sources: Vec<(Harness, PathBuf)>,
    /// Distributed mode; `None` unless the user opted in with a sync folder.
    pub(crate) sync: Option<crate::sync::SyncSettings>,
    pub start_in_read_screen: bool,
    pub cwd: std::path::PathBuf,
    pub workspace_path: Option<std::path::PathBuf>,
    pub usage_days: u32,
    pub refresh_usage_secs: u64,
    pub refresh_limits_secs: u64,
    pub usage_scan_limits: crate::usage::ScanLimits,
    pub rebuild_cache_on_start: bool,
    pub(crate) system_locale: SystemLocale,
    pub(crate) history_project_roots: Vec<PathBuf>,
    pub(crate) history_deep_depth: u8,
    pub(crate) history_deep_max_depth: u8,
    pub(crate) history_catalog_max_candidates: usize,
    pub(crate) history_catalog_scan_budget_ms: u64,
    pub(crate) pricing: crate::pricing::Pricing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveLimitsMode {
    Auto,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChartOrientation {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiStatGrouping {
    Day,
    Week,
    Month,
}

impl ApiStatGrouping {
    fn toggled(self) -> Self {
        match self {
            Self::Day => Self::Week,
            Self::Week => Self::Month,
            Self::Month => Self::Day,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiStatGraph {
    Bars,
    Heat,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AccentTheme {
    Red,
    Orange,
    Yellow,
    Chartreuse,
    Green,
    SpringGreen,
    #[default]
    Cyan,
    Azure,
    Blue,
    Violet,
    Magenta,
    Rose,
    Gray,
}

impl AccentTheme {
    pub(crate) const ALL: [Self; 13] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Chartreuse,
        Self::Green,
        Self::SpringGreen,
        Self::Cyan,
        Self::Azure,
        Self::Blue,
        Self::Violet,
        Self::Magenta,
        Self::Rose,
        Self::Gray,
    ];

    pub(crate) fn colors(self) -> (Color, Color) {
        match self {
            Self::Cyan => (Color::Cyan, Color::LightCyan),
            Self::Red => (Color::Red, Color::LightRed),
            Self::Orange => (Color::Rgb(128, 64, 0), Color::Rgb(255, 128, 0)),
            Self::Chartreuse => (Color::Rgb(64, 128, 0), Color::Rgb(128, 255, 0)),
            Self::Green => (Color::Green, Color::LightGreen),
            Self::SpringGreen => (Color::Rgb(0, 128, 64), Color::Rgb(0, 255, 128)),
            Self::Yellow => (Color::Yellow, Color::LightYellow),
            Self::Azure => (Color::Rgb(0, 64, 128), Color::Rgb(0, 128, 255)),
            Self::Blue => (Color::Blue, Color::LightBlue),
            Self::Violet => (Color::Rgb(64, 0, 128), Color::Rgb(128, 0, 255)),
            Self::Magenta => (Color::Magenta, Color::LightMagenta),
            Self::Rose => (Color::Rgb(128, 0, 64), Color::Rgb(255, 0, 128)),
            Self::Gray => (Color::Gray, Color::White),
        }
    }

    pub(crate) fn text_color(self) -> Color {
        self.colors().1
    }

    fn store_value(self) -> &'static str {
        match self {
            Self::Cyan => "cyan",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Chartreuse => "chartreuse",
            Self::Green => "green",
            Self::SpringGreen => "spring-green",
            Self::Yellow => "yellow",
            Self::Azure => "azure",
            Self::Blue => "blue",
            Self::Violet => "violet",
            Self::Magenta => "magenta",
            Self::Rose => "rose",
            Self::Gray => "gray",
        }
    }

    fn from_store(value: &str) -> Option<Self> {
        match value {
            "cyan" => Some(Self::Cyan),
            "red" => Some(Self::Red),
            "orange" => Some(Self::Orange),
            "chartreuse" => Some(Self::Chartreuse),
            "green" => Some(Self::Green),
            "spring-green" => Some(Self::SpringGreen),
            "yellow" => Some(Self::Yellow),
            "azure" => Some(Self::Azure),
            "blue" => Some(Self::Blue),
            "violet" => Some(Self::Violet),
            "magenta" => Some(Self::Magenta),
            "rose" => Some(Self::Rose),
            "gray" => Some(Self::Gray),
            _ => None,
        }
    }

    pub(crate) fn cycled(self) -> Self {
        match self {
            Self::Red => Self::Orange,
            Self::Orange => Self::Yellow,
            Self::Yellow => Self::Chartreuse,
            Self::Chartreuse => Self::Green,
            Self::Green => Self::SpringGreen,
            Self::SpringGreen => Self::Cyan,
            Self::Cyan => Self::Azure,
            Self::Azure => Self::Blue,
            Self::Blue => Self::Violet,
            Self::Violet => Self::Magenta,
            Self::Magenta => Self::Rose,
            Self::Rose => Self::Gray,
            Self::Gray => Self::Red,
        }
    }
}

/// The color theme of each harness. A harness's USAGE chart and cards use its
/// own theme; the rest of the screen uses the theme of the focused harness
/// (`AppState::focused_harness`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HarnessThemes {
    pub(crate) codex: AccentTheme,
    pub(crate) claude: AccentTheme,
    pub(crate) antigravity: AccentTheme,
    pub(crate) grok: AccentTheme,
}

impl Default for HarnessThemes {
    fn default() -> Self {
        Self {
            codex: AccentTheme::Cyan,
            claude: AccentTheme::Orange,
            antigravity: AccentTheme::Violet,
            grok: AccentTheme::Green,
        }
    }
}

impl HarnessThemes {
    pub(crate) fn get(self, harness: Harness) -> AccentTheme {
        match harness {
            Harness::Codex => self.codex,
            Harness::Claude => self.claude,
            Harness::Antigravity => self.antigravity,
            Harness::Grok => self.grok,
        }
    }

    /// Returns whether the theme changed.
    fn set(&mut self, harness: Harness, theme: AccentTheme) -> bool {
        let slot = match harness {
            Harness::Codex => &mut self.codex,
            Harness::Claude => &mut self.claude,
            Harness::Antigravity => &mut self.antigravity,
            Harness::Grok => &mut self.grok,
        };
        let changed = *slot != theme;
        *slot = theme;
        changed
    }
}

/// Source of the Claude Code subscription limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeLimitsMode {
    /// The snapshot `llmon statusline` records (no credentials).
    StatusLine,
    /// The OAuth usage endpoint with Claude Code's token (opt-in).
    OAuth,
    Off,
}

/// The event for one read of the status-line snapshot.
fn status_line_event(result: Result<Option<ClaudeLimits>>) -> AppEvent {
    match result {
        Ok(Some(limits)) => AppEvent::ClaudeLimitsUpdated(Ok(limits)),
        Ok(None) => AppEvent::ClaudeLimitsUnavailable {
            message: "Not set up".to_string(),
            is_error: false,
        },
        Err(err) => AppEvent::ClaudeLimitsUpdated(Err(err)),
    }
}

/// Days the MODELS and COST screens cover, and (with today) the top models
/// of the USAGE screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DayRange {
    Today,
    AllTime,
    Last7Days,
    Last30Days,
}

impl DayRange {
    /// The ranges of the MODELS and COST screens, whose charts need more
    /// than one day.
    pub(crate) const ALL: [Self; 3] = [Self::AllTime, Self::Last7Days, Self::Last30Days];
    /// The ranges of the top models on the USAGE screen.
    pub(crate) const WITH_TODAY: [Self; 4] = [
        Self::Today,
        Self::Last7Days,
        Self::Last30Days,
        Self::AllTime,
    ];

    /// The next of `ALL`.
    fn cycled(self) -> Self {
        match self {
            Self::Today | Self::AllTime => Self::Last7Days,
            Self::Last7Days => Self::Last30Days,
            Self::Last30Days => Self::AllTime,
        }
    }

    /// The next of `WITH_TODAY`.
    pub(crate) fn cycled_with_today(self) -> Self {
        let position = Self::WITH_TODAY.iter().position(|range| *range == self);
        Self::WITH_TODAY[position.map_or(0, |index| (index + 1) % Self::WITH_TODAY.len())]
    }

    /// Number of trailing days, or `None` for all indexed history.
    pub(crate) fn days(self) -> Option<usize> {
        match self {
            Self::Today => Some(1),
            Self::AllTime => None,
            Self::Last7Days => Some(7),
            Self::Last30Days => Some(30),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::AllTime => "All time",
            Self::Last7Days => "Last 7 days",
            Self::Last30Days => "Last 30 days",
        }
    }

    pub(crate) fn short_label(self) -> &'static str {
        match self {
            Self::Today => "TODAY",
            Self::AllTime => "ALL",
            Self::Last7Days => "7D",
            Self::Last30Days => "30D",
        }
    }

    fn store_value(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::AllTime => "all",
            Self::Last7Days => "7d",
            Self::Last30Days => "30d",
        }
    }

    fn from_store(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|range| range.store_value() == value)
    }

    fn from_store_with_today(value: &str) -> Option<Self> {
        Self::WITH_TODAY
            .into_iter()
            .find(|range| range.store_value() == value)
    }
}

/// Which harness the USAGE screen shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum HarnessView {
    /// The two harnesses of the page side by side.
    #[default]
    Combined,
    Codex,
    Claude,
    Antigravity,
    Grok,
}

impl HarnessView {
    pub(crate) fn single(harness: Harness) -> Self {
        match harness {
            Harness::Codex => Self::Codex,
            Harness::Claude => Self::Claude,
            Harness::Antigravity => Self::Antigravity,
            Harness::Grok => Self::Grok,
        }
    }

    /// The harness of a single view; `None` for the combined one.
    pub(crate) fn harness(self) -> Option<Harness> {
        match self {
            Self::Combined => None,
            Self::Codex => Some(Harness::Codex),
            Self::Claude => Some(Harness::Claude),
            Self::Antigravity => Some(Harness::Antigravity),
            Self::Grok => Some(Harness::Grok),
        }
    }

    /// The next view of a page: combined, then each of its harnesses.
    pub(crate) fn next(self, page: HarnessPage) -> Self {
        let list = page.slice();
        match self
            .harness()
            .and_then(|harness| list.iter().position(|candidate| *candidate == harness))
        {
            None if self.harness().is_none() => Self::single(list[0]),
            None => Self::single(list[0]),
            Some(position) => list
                .get(position + 1)
                .map_or(Self::Combined, |next| Self::single(*next)),
        }
    }

    /// The same view on another page: the harness in the same position.
    pub(crate) fn on_page(self, page: HarnessPage) -> Self {
        match self.harness() {
            None => Self::Combined,
            Some(harness) => Self::single(harness.on_page(page)),
        }
    }

    fn store_value(self) -> &'static str {
        match self.harness() {
            None => "combined",
            Some(harness) => harness.key(),
        }
    }

    fn from_store(value: &str) -> Option<Self> {
        match value {
            "combined" => Some(Self::Combined),
            _ => Harness::from_key(value).map(Self::single),
        }
    }
}

/// Whose usage the screens show in distributed mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MachineScope {
    /// This machine plus the other machines of the sync folder.
    #[default]
    All,
    ThisPc,
    /// One of the other machines alone.
    Peer(crate::sync::PeerKey),
}

impl MachineScope {
    fn store_value(self) -> String {
        match self {
            Self::All => "all".to_string(),
            Self::ThisPc => "this".to_string(),
            Self::Peer(key) => format!("peer:{}", key.store_text()),
        }
    }

    fn from_store(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "this" => Some(Self::ThisPc),
            _ => value
                .strip_prefix("peer:")
                .and_then(crate::sync::PeerKey::from_store_text)
                .map(Self::Peer),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BarFillMode {
    #[default]
    Semigraphic,
    DualColorBackground,
}

impl BarFillMode {
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Semigraphic => Self::DualColorBackground,
            Self::DualColorBackground => Self::Semigraphic,
        }
    }

    fn store_value(self) -> &'static str {
        match self {
            Self::Semigraphic => "semigraphic",
            Self::DualColorBackground => "dual-color-background",
        }
    }

    fn from_store(value: &str) -> Option<Self> {
        match value {
            "semigraphic" => Some(Self::Semigraphic),
            "dual-color-background" => Some(Self::DualColorBackground),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum UsageCommand {
    RefreshAll,
    ToggleMetric,
    ToggleRange,
    /// The window of the top models (today, 7 days, 30 days, all).
    CycleTopModelsRange,
    ToggleZone,
    ToggleOrientation,
    ScrollOlder,
    ScrollNewer,
    PageOlder,
    PageNewer,
    ScrollOldest,
    ScrollNewest,
    CycleHarnessView,
    SwitchUsageFocus,
    ToggleHelp,
    ConfirmContinue,
}

/// Keys of the MODELS and COST screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeScreenCommand {
    Refresh,
    CycleRange,
    CycleHarnessView,
    ToggleHelp,
    /// Moves the COST screen's project selection by this many rows.
    MoveProjectSelection(isize),
    FirstProject,
    LastProject,
}

#[derive(Debug)]
enum AppEvent {
    UsageUpdated(crate::harness::Harness, Result<LocalUsageSnapshot>),
    ClaudeLimitsUpdated(Result<ClaudeLimits>),
    /// A read of the quota `llmon agy-statusline` recorded; `None` before the
    /// status line has run.
    AntigravityLimitsUpdated(Result<Option<ClaudeLimits>>),
    /// The `claude -p /usage` fallback failed (`Some`) or recovered (`None`).
    ClaudeLimitsPollError(Option<String>),
    ClaudeLimitsUnavailable {
        message: String,
        is_error: bool,
    },
    LimitsUpdated(Result<AccountRateLimits>),
    LimitResetConsumed(Result<ResetCreditOutcome>),
    AccountUsageUpdated(Result<AccountUsage>),
    AccountApiUnavailable {
        message: String,
        is_error: bool,
    },
    /// The sync file was written (bytes) or could not be.
    SyncPublished(Result<usize>),
    /// The other machines' files were read, or the folder could not be.
    PeersUpdated(Result<crate::sync::PeerScan>),
    HistoryCatalogProgress(crate::read::catalog::CatalogProgress),
    HistoryCatalogUpdated {
        strict: crate::read::scan::Catalog,
        snapshot: crate::read::catalog::CatalogSnapshot,
        from_cache: bool,
    },
    HistoryCatalogFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveScreen {
    Usage,
    Models,
    Cost,
    Activity,
    ApiStat,
    LimitResets,
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiClickAction {
    SetScreen(ActiveScreen),
    SetHarnessView(HarnessView),
    SetHarnessPage(HarnessPage),
    SetDisplayStyle(DisplayStyle),
    SetAccentTheme(AccentTheme),
    /// Selects the chart of the combined USAGE view that the color theme
    /// control edits.
    SetUsageFocus(Harness),
    SetModelsRange(DayRange),
    SetCostRange(DayRange),
    /// The window of the top models on the USAGE screen.
    SetTopModelsRange(DayRange),
    SelectCostProject(usize),
    SetMachineScope(MachineScope),
    ToggleBarFillMode,
    SetHistoryProjectMode(crate::read::catalog::ProjectViewMode),
    ConfirmHistoryCatalogScan,
    CancelHistoryCatalogScan,
    DecreaseHistoryDepth,
    IncreaseHistoryDepth,
    HistoryDepthWheel,
    SetMetric(UsageMetric),
    SetRange(ChartRange),
    SetUsageZone(UsageZone),
    SetOrientation(ChartOrientation),
    SetApiStatGrouping(ApiStatGrouping),
    SetApiStatGraph(ApiStatGraph),
    SetApiStatOrientation(ChartOrientation),
    ScrollUsageOlder,
    ScrollUsageNewer,
    SetUsageScrollOffset(usize),
    ScrollApiStatOlder,
    ScrollApiStatNewer,
    SetApiStatScrollOffset(usize),
    ScrollActivityOlder,
    ScrollActivityNewer,
    SetActivityScrollOffset(usize),
    DecreaseProjects,
    IncreaseProjects,
    PromptLimitReset,
    ConfirmLimitReset,
    CancelLimitReset,
    PromptQuit,
    CancelQuit,
    ConfirmQuit,
    ToggleQuitDontAskAgain,
    PromptQuitConfirmationPreference,
    ConfirmQuitConfirmationPreference,
    CancelQuitConfirmationPreference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UiHitTarget {
    pub(crate) area: Rect,
    pub(crate) action: UiClickAction,
}

impl UiHitTarget {
    fn contains(self, column: u16, row: u16) -> bool {
        column >= self.area.x
            && column < self.area.x.saturating_add(self.area.width)
            && row >= self.area.y
            && row < self.area.y.saturating_add(self.area.height)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputOutcome {
    Continue(bool),
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitConfirmationCommand {
    Confirm,
    Cancel,
    QuitImmediately,
    ToggleDontAskAgain,
    SelectYes,
    SelectNo,
}

#[derive(Debug, Clone, Copy)]
enum ActivityCommand {
    RefreshAll,
    ToggleMetric,
    IncreaseProjects,
    DecreaseProjects,
    ScrollOlder,
    ScrollNewer,
    PageOlder,
    PageNewer,
    ScrollOldest,
    ScrollNewest,
    CycleHarnessView,
    ToggleHelp,
}

#[derive(Debug, Clone, Copy)]
enum LimitResetCommand {
    RefreshLimits,
    ToggleHelp,
}

#[derive(Debug, Clone, Copy)]
enum ApiStatCommand {
    Refresh,
    ToggleGrouping,
    ToggleGraph,
    ToggleOrientation,
    ScrollOlder,
    ScrollNewer,
    PageOlder,
    PageNewer,
    ScrollOldest,
    ScrollNewest,
    ToggleHelp,
}

fn next_active_screen(screen: ActiveScreen) -> ActiveScreen {
    match screen {
        ActiveScreen::Usage => ActiveScreen::Models,
        ActiveScreen::Models => ActiveScreen::Cost,
        ActiveScreen::Cost => ActiveScreen::ApiStat,
        ActiveScreen::ApiStat => ActiveScreen::Activity,
        ActiveScreen::Activity => ActiveScreen::LimitResets,
        ActiveScreen::LimitResets => ActiveScreen::Read,
        ActiveScreen::Read => ActiveScreen::Usage,
    }
}

/// Whether a page has the screen: APISTAT and LIMITS are Codex account
/// screens, so every page that has Codex.
fn page_has_screen(page: HarnessPage, screen: ActiveScreen) -> bool {
    page.contains(Harness::Codex)
        || !matches!(screen, ActiveScreen::ApiStat | ActiveScreen::LimitResets)
}

/// The screen after `screen` on `page`.
fn next_screen_on_page(screen: ActiveScreen, page: HarnessPage) -> ActiveScreen {
    let mut next = next_active_screen(screen);
    while !page_has_screen(page, next) {
        next = next_active_screen(next);
    }
    next
}

/// Distributed mode state. `AppState::sync` is `None` unless the user opted
/// in with a sync folder.
pub(crate) struct SyncState {
    pub(crate) settings: crate::sync::SyncSettings,
    /// This machine's usage per harness, from the latest snapshots.
    exports: BTreeMap<Harness, std::sync::Arc<crate::usage::UsageExport>>,
    /// Harnesses that will report usage, and when the run started.
    expected_harnesses: usize,
    started_at: Instant,
    /// The latest file for the publisher task to write.
    tx: watch::Sender<Option<std::sync::Arc<crate::sync::SyncFile>>>,
    /// New usage since the last file was queued.
    dirty: bool,
    last_queued_at: Option<Instant>,
    pub(crate) last_published_at: Option<Instant>,
    pub(crate) error: Option<String>,
    /// The other machines, from the latest read of the sync folder.
    pub(crate) peers: Vec<std::sync::Arc<crate::sync::SyncFile>>,
    /// Files of the folder that were skipped, each with the reason.
    pub(crate) problems: Vec<String>,
    pub(crate) read_error: Option<String>,
    /// The other machines' sessions, for HISTORY.
    pub(crate) remote_sessions: std::sync::Arc<Vec<crate::read::scan::SessionSummary>>,
    /// Each harness's snapshot with the other machines' usage added.
    usage_all: BTreeMap<Harness, std::sync::Arc<LocalUsageSnapshot>>,
    /// Each harness's snapshot of one other machine's usage alone.
    usage_peers: BTreeMap<(Harness, crate::sync::PeerKey), std::sync::Arc<LocalUsageSnapshot>>,
    /// The sessions of each other machine, for HISTORY.
    peer_sessions:
        BTreeMap<crate::sync::PeerKey, std::sync::Arc<Vec<crate::read::scan::SessionSummary>>>,
    /// Stands in for a machine that has no sessions (one `Arc`, so the
    /// browser sees no change from frame to frame).
    no_sessions: std::sync::Arc<Vec<crate::read::scan::SessionSummary>>,
}

impl std::fmt::Debug for SyncState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncState")
            .field("dir", &self.settings.dir)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl SyncState {
    pub(crate) fn new(
        settings: crate::sync::SyncSettings,
        tx: watch::Sender<Option<std::sync::Arc<crate::sync::SyncFile>>>,
        expected_harnesses: usize,
    ) -> Self {
        Self {
            settings,
            exports: BTreeMap::new(),
            expected_harnesses,
            started_at: Instant::now(),
            tx,
            dirty: false,
            last_queued_at: None,
            last_published_at: None,
            error: None,
            peers: Vec::new(),
            problems: Vec::new(),
            read_error: None,
            remote_sessions: std::sync::Arc::new(Vec::new()),
            usage_all: BTreeMap::new(),
            usage_peers: BTreeMap::new(),
            peer_sessions: BTreeMap::new(),
            no_sessions: std::sync::Arc::new(Vec::new()),
        }
    }

    /// Takes the latest read of the sync folder.
    pub(crate) fn apply_scan(&mut self, scan: crate::sync::PeerScan) {
        self.peers = scan.peers;
        self.problems = scan.problems;
        self.read_error = None;
        self.remote_sessions = std::sync::Arc::new(crate::sync::remote_sessions(&self.peers));
        self.peer_sessions = sessions_by_machine(&self.remote_sessions);
    }

    /// The other machines, by name.
    pub(crate) fn peers_by_name(&self) -> Vec<&std::sync::Arc<crate::sync::SyncFile>> {
        let mut peers: Vec<_> = self.peers.iter().collect();
        peers.sort_by_cached_key(|peer| {
            (
                peer.machine.name.to_lowercase(),
                peer.machine.id.to_lowercase(),
            )
        });
        peers
    }

    /// What HISTORY lists for a scope: the other machines' sessions, whether
    /// to list them, and whether this machine's own sessions are left out.
    pub(crate) fn history_view(
        &self,
        scope: MachineScope,
    ) -> (
        std::sync::Arc<Vec<crate::read::scan::SessionSummary>>,
        bool,
        bool,
    ) {
        match scope {
            MachineScope::All => (self.remote_sessions.clone(), true, false),
            MachineScope::ThisPc => (self.remote_sessions.clone(), false, false),
            MachineScope::Peer(key) => (
                self.peer_sessions
                    .get(&key)
                    .unwrap_or(&self.no_sessions)
                    .clone(),
                true,
                true,
            ),
        }
    }

    fn note_usage(
        &mut self,
        harness: Harness,
        export: Option<std::sync::Arc<crate::usage::UsageExport>>,
    ) {
        if let Some(export) = export {
            self.exports.insert(harness, export);
            self.dirty = true;
        }
    }
}

/// Queues this machine's sync file when there is new usage, at most once per
/// `SYNC_MIN_INTERVAL`. The publisher task writes it.
fn queue_sync_publish(state: &mut AppState) {
    let Some(sync) = state.sync.as_mut() else {
        return;
    };
    if !sync.dirty
        || sync.exports.is_empty()
        || sync
            .last_queued_at
            .is_some_and(|at| at.elapsed() < SYNC_MIN_INTERVAL)
    {
        return;
    }
    // The first file describes every harness, so other machines never see a
    // half-empty one.
    if sync.last_queued_at.is_none()
        && sync.exports.len() < sync.expected_harnesses
        && sync.started_at.elapsed() < SYNC_FIRST_WAIT
    {
        return;
    }
    let catalog = state.read_browser.strict_catalog_clone();
    let file = crate::sync::build_sync_file(
        &sync.settings.machine,
        &sync.exports,
        &catalog,
        sync.settings.share_titles,
        unix_time_seconds(),
    );
    sync.dirty = false;
    sync.last_queued_at = Some(Instant::now());
    let _ = sync.tx.send(Some(std::sync::Arc::new(file)));
}

/// Builds each harness's snapshot again with the other machines' usage added,
/// from what the local snapshot was built from: no log is read.
pub(crate) fn refresh_merged_usage(state: &mut AppState) {
    let Some(sync) = state.sync.as_mut() else {
        return;
    };
    sync.usage_all.clear();
    sync.usage_peers.clear();
    if sync.peers.is_empty() {
        return;
    }
    let local_offset = crate::sync::local_utc_offset_minutes();
    for harness in crate::harness::ALL_HARNESSES {
        let local = match harness {
            Harness::Codex => state.codex_usage.as_ref(),
            Harness::Claude => state.claude_usage.as_ref(),
            Harness::Antigravity => state.antigravity_usage.as_ref(),
            Harness::Grok => state.grok_usage.as_ref(),
        };
        let Some(parts) = local.and_then(|snapshot| snapshot.parts.as_ref()) else {
            continue;
        };
        let remote = crate::sync::remote_usage(&sync.peers, harness, local_offset);
        if !remote.is_empty() {
            sync.usage_all
                .insert(harness, std::sync::Arc::new(parts.build(&remote)));
        }
        // Each machine alone, also when it has no usage of this harness
        // (an empty snapshot, so its scope never shows this machine's).
        for peer in &sync.peers {
            let remote =
                crate::sync::remote_usage(std::slice::from_ref(peer), harness, local_offset);
            sync.usage_peers.insert(
                (harness, peer.machine.key()),
                std::sync::Arc::new(parts.build_remote_only(&remote)),
            );
        }
    }
}

#[derive(Debug)]
pub(crate) struct AppState {
    pub(crate) active_screen: ActiveScreen,
    pub(crate) metric: UsageMetric,
    pub(crate) range: ChartRange,
    pub(crate) usage_zone: UsageZone,
    pub(crate) orientation: ChartOrientation,
    pub(crate) api_stat_grouping: ApiStatGrouping,
    pub(crate) api_stat_graph: ApiStatGraph,
    pub(crate) api_stat_orientation: ChartOrientation,
    pub(crate) usage_period_offset: usize,
    pub(crate) usage_visible_periods: usize,
    pub(crate) usage_total_periods: usize,
    pub(crate) usage_scroll_area: Option<Rect>,
    /// The COST screen's BY PROJECT list: selected row and scroll, its rows
    /// (set while drawing), and its area for the mouse wheel.
    pub(crate) cost_projects: ratatui::widgets::ListState,
    pub(crate) cost_project_count: usize,
    pub(crate) cost_projects_area: Option<Rect>,
    pub(crate) api_stat_period_offset: usize,
    pub(crate) api_stat_visible_periods: usize,
    pub(crate) api_stat_total_periods: usize,
    pub(crate) api_stat_scroll_area: Option<Rect>,
    pub(crate) activity_project_limit: usize,
    pub(crate) activity_week_offset: usize,
    pub(crate) activity_visible_weeks: usize,
    pub(crate) activity_total_weeks: usize,
    pub(crate) activity_scroll_area: Option<Rect>,
    pub(crate) show_help: bool,
    pub(crate) workspace_path: Option<std::path::PathBuf>,
    pub(crate) no_sessions_confirm_open: bool,
    pub(crate) no_sessions_confirm_dismissed: bool,
    pub(crate) quit_confirm_open: bool,
    pub(crate) quit_confirm_yes_selected: bool,
    pub(crate) quit_dont_ask_again: bool,
    pub(crate) skip_quit_confirmation: bool,
    pub(crate) quit_preference_prompt: Option<bool>,
    pub(crate) history_project_roots: Vec<PathBuf>,
    pub(crate) history_catalog_max_depth: u8,
    pub(crate) history_catalog_max_directories: usize,
    pub(crate) history_catalog_config_path: PathBuf,
    pub(crate) history_catalog_scan_prompt: bool,
    pub(crate) display_style: DisplayStyle,
    pub(crate) harness_themes: HarnessThemes,
    pub(crate) bar_fill_mode: BarFillMode,
    pub(crate) system_locale: SystemLocale,
    pub(crate) mouse_position: Option<(u16, u16)>,
    pub(crate) ui_hit_targets: Vec<UiHitTarget>,

    pub(crate) harness_view: HarnessView,
    /// Which pair of harnesses the screens show (keys `1` and `2`, F3).
    pub(crate) harness_page: HarnessPage,
    /// Distributed mode; `None` unless the user opted in.
    pub(crate) sync: Option<SyncState>,
    pub(crate) machine_scope: MachineScope,
    /// The selected chart of the combined USAGE view.
    pub(crate) usage_focus: Harness,
    pub(crate) models_range: DayRange,
    pub(crate) cost_range: DayRange,
    pub(crate) top_models_range: DayRange,
    pub(crate) pricing: crate::pricing::Pricing,

    pub(crate) codex_usage: Option<std::sync::Arc<LocalUsageSnapshot>>,
    pub(crate) codex_usage_updated_at: Option<Instant>,
    pub(crate) codex_usage_error: Option<String>,
    pub(crate) claude_usage: Option<std::sync::Arc<LocalUsageSnapshot>>,
    pub(crate) claude_usage_updated_at: Option<Instant>,
    pub(crate) claude_usage_error: Option<String>,
    pub(crate) antigravity_usage: Option<std::sync::Arc<LocalUsageSnapshot>>,
    pub(crate) antigravity_usage_updated_at: Option<Instant>,
    pub(crate) antigravity_usage_error: Option<String>,
    pub(crate) grok_usage: Option<std::sync::Arc<LocalUsageSnapshot>>,
    pub(crate) grok_usage_updated_at: Option<Instant>,
    pub(crate) grok_usage_error: Option<String>,

    pub(crate) claude_limits: Option<ClaudeLimits>,
    pub(crate) claude_limits_updated_at: Option<Instant>,
    /// The Antigravity quota from the status-line capture.
    pub(crate) antigravity_limits: Option<ClaudeLimits>,
    pub(crate) antigravity_limits_error: Option<String>,
    pub(crate) claude_limits_error: Option<String>,
    pub(crate) claude_limits_notice: Option<String>,
    pub(crate) claude_limits_poll_error: Option<String>,
    pub(crate) claude_limits_mode: ClaudeLimitsMode,

    pub(crate) limits: Option<AccountRateLimits>,
    pub(crate) limits_updated_at: Option<Instant>,
    pub(crate) limits_error: Option<String>,
    pub(crate) limits_notice: Option<String>,
    pub(crate) limits_enabled: bool,
    pub(crate) limit_reset_confirm_open: bool,
    pub(crate) limit_reset_confirm_yes_selected: bool,
    pub(crate) limit_reset_in_flight: bool,
    pub(crate) limit_reset_cooldown_until: Option<i64>,
    pub(crate) limit_reset_notice: Option<String>,
    pub(crate) limit_reset_error: Option<String>,

    pub(crate) account_usage: Option<AccountUsage>,
    pub(crate) account_usage_updated_at: Option<Instant>,
    pub(crate) account_usage_error: Option<String>,
    pub(crate) account_usage_notice: Option<String>,
    pub(crate) account_usage_enabled: bool,
    pub(crate) read_browser: crate::read::tui::BrowserState,
}

const STATE_STORE_SCHEMA_VERSION: u32 = 4;
const STATE_STORE_FILE_NAME: &str = "state.json";
const STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const IDLE_UI_TICK: Duration = Duration::from_secs(1);
/// The sync file is rebuilt at most this often.
const SYNC_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// How often the sync folder is read for the other machines' files.
const SYNC_POLL: Duration = Duration::from_secs(30);
/// The first sync file waits for every harness's first snapshot, but not
/// longer than this (a cold first scan can take a while).
const SYNC_FIRST_WAIT: Duration = Duration::from_secs(90);
/// An unchanged sync file is written again after this long, so other
/// machines can tell this one is still running.
const SYNC_HEARTBEAT: Duration = Duration::from_secs(15 * 60);
const LIMIT_RESET_COOLDOWN_SECS: i64 = 60 * 60;
const LIMIT_EXHAUSTED_EPSILON: f64 = 0.01;
static LIMIT_RESET_ATTEMPT_SEQUENCE: AtomicU64 = AtomicU64::new(1);
pub(crate) const DEFAULT_ACTIVITY_PROJECT_LIMIT: usize = 5;
pub(crate) const MIN_ACTIVITY_PROJECT_LIMIT: usize = 1;
pub(crate) const MAX_ACTIVITY_PROJECT_LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
enum LimitsWake {
    Poll,
    ConsumeReset(String),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LimitResetButtonState {
    Enabled,
    Disabled,
    Cooldown(u64),
    InFlight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PersistedUiState {
    harness_view: HarnessView,
    harness_page: HarnessPage,
    machine_scope: MachineScope,
    usage_focus: Harness,
    models_range: DayRange,
    cost_range: DayRange,
    top_models_range: DayRange,
    metric: UsageMetric,
    range: ChartRange,
    usage_zone: UsageZone,
    orientation: ChartOrientation,
    api_stat_grouping: ApiStatGrouping,
    api_stat_graph: ApiStatGraph,
    api_stat_orientation: ChartOrientation,
    activity_project_limit: usize,
    workspace_path: Option<PathBuf>,
    no_sessions_confirm_dismissed: bool,
    display_style: DisplayStyle,
    harness_themes: HarnessThemes,
    bar_fill_mode: BarFillMode,
    skip_quit_confirmation: bool,
    limit_reset_cooldown_until: Option<i64>,
    history_project_view_mode: crate::read::catalog::ProjectViewMode,
    history_deep_depth: u8,
    history_selected_projects: BTreeSet<String>,
    history_explicitly_excluded_projects: BTreeSet<String>,
    history_expanded_remote_groups: BTreeSet<String>,
}

impl PersistedUiState {
    fn default_for_workspace(workspace_path: Option<PathBuf>) -> Self {
        Self {
            harness_view: HarnessView::default(),
            harness_page: HarnessPage::default(),
            machine_scope: MachineScope::default(),
            usage_focus: Harness::Codex,
            models_range: DayRange::Last30Days,
            cost_range: DayRange::Last30Days,
            top_models_range: DayRange::Last30Days,
            metric: UsageMetric::Tokens,
            range: ChartRange::Day,
            usage_zone: UsageZone::Local,
            orientation: ChartOrientation::Horizontal,
            api_stat_grouping: ApiStatGrouping::Day,
            api_stat_graph: ApiStatGraph::Bars,
            api_stat_orientation: ChartOrientation::Vertical,
            activity_project_limit: DEFAULT_ACTIVITY_PROJECT_LIMIT,
            workspace_path,
            no_sessions_confirm_dismissed: false,
            display_style: DisplayStyle::Classic,
            harness_themes: HarnessThemes::default(),
            bar_fill_mode: BarFillMode::default(),
            skip_quit_confirmation: false,
            limit_reset_cooldown_until: None,
            history_project_view_mode: crate::read::catalog::ProjectViewMode::Strict,
            history_deep_depth: crate::read::catalog::DEFAULT_DEEP_DEPTH,
            history_selected_projects: BTreeSet::new(),
            history_explicitly_excluded_projects: BTreeSet::new(),
            history_expanded_remote_groups: BTreeSet::new(),
        }
    }

    fn from_app_state(state: &AppState) -> Self {
        Self {
            harness_view: state.harness_view,
            harness_page: state.harness_page,
            machine_scope: state.machine_scope,
            usage_focus: state.usage_focus,
            models_range: state.models_range,
            cost_range: state.cost_range,
            top_models_range: state.top_models_range,
            metric: state.metric,
            range: state.range,
            usage_zone: state.usage_zone,
            orientation: state.orientation,
            api_stat_grouping: state.api_stat_grouping,
            api_stat_graph: state.api_stat_graph,
            api_stat_orientation: state.api_stat_orientation,
            activity_project_limit: state.activity_project_limit,
            workspace_path: state.workspace_path.clone(),
            no_sessions_confirm_dismissed: state.no_sessions_confirm_dismissed,
            display_style: state.display_style,
            harness_themes: state.harness_themes,
            bar_fill_mode: state.bar_fill_mode,
            skip_quit_confirmation: state.skip_quit_confirmation,
            limit_reset_cooldown_until: state
                .limit_reset_cooldown_until
                .filter(|until| *until > unix_time_seconds()),
            history_project_view_mode: state.read_browser.project_mode(),
            history_deep_depth: state.read_browser.deep_depth(),
            history_selected_projects: state.read_browser.selected_projects().clone(),
            history_explicitly_excluded_projects: state
                .read_browser
                .explicitly_excluded_projects()
                .clone(),
            history_expanded_remote_groups: state.read_browser.expanded_remote_groups().clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateStore {
    schema_version: u32,
    #[serde(default)]
    global: StoredGlobalState,
    #[serde(default)]
    workspaces: BTreeMap<String, StoredWorkspaceState>,
}

impl Default for StateStore {
    fn default() -> Self {
        Self {
            schema_version: STATE_STORE_SCHEMA_VERSION,
            global: StoredGlobalState::default(),
            workspaces: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredGlobalState {
    #[serde(default)]
    harness_view: Option<String>,
    harness_page: Option<String>,
    machine_scope: Option<String>,
    usage_focus: Option<String>,
    models_range: Option<String>,
    cost_range: Option<String>,
    top_models_range: Option<String>,
    metric: Option<String>,
    range: Option<String>,
    usage_zone: Option<String>,
    orientation: Option<String>,
    api_stat_grouping: Option<String>,
    api_stat_graph: Option<String>,
    api_stat_orientation: Option<String>,
    activity_project_limit: Option<usize>,
    display_style: Option<String>,
    /// The single theme of earlier versions; read as the Codex theme.
    #[serde(default, skip_serializing)]
    accent_theme: Option<String>,
    codex_accent_theme: Option<String>,
    claude_accent_theme: Option<String>,
    antigravity_accent_theme: Option<String>,
    grok_accent_theme: Option<String>,
    bar_fill_mode: Option<String>,
    #[serde(default)]
    skip_quit_confirmation: bool,
    limit_reset_cooldown_until: Option<i64>,
    last_workspace_path: Option<String>,
    history_project_view_mode: Option<String>,
    history_deep_depth: Option<u8>,
    #[serde(default)]
    history_selected_projects: Vec<String>,
    #[serde(default)]
    history_explicitly_excluded_projects: Vec<String>,
    #[serde(default)]
    history_expanded_remote_groups: Vec<String>,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredWorkspaceState {
    no_sessions_confirm_dismissed: bool,
    updated_at: i64,
}

pub async fn run(config: Config) -> Result<()> {
    let mut terminal = crate::ui::init_terminal()?;
    let result = run_inner(&mut terminal, config).await;
    crate::ui::restore_terminal(&mut terminal)?;
    result
}

async fn run_inner(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    config: Config,
) -> Result<()> {
    let (input_tx, mut input_rx) = mpsc::channel::<Event>(64);
    let (evt_tx, mut evt_rx) = mpsc::channel::<AppEvent>(64);
    let (usage_refresh_tx, usage_refresh_rx) = mpsc::channel::<()>(1);
    let (limits_refresh_tx, limits_refresh_rx) = mpsc::channel::<()>(1);
    let (limit_reset_tx, limit_reset_rx) = mpsc::channel::<String>(4);
    let (catalog_refresh_tx, catalog_refresh_rx) = mpsc::channel::<()>(1);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let restored_ui_state = load_persisted_ui_state_with_history_depth(
        &config.llmon_home,
        config.workspace_path.as_deref(),
        config.history_deep_depth,
    )
    .unwrap_or_else(|_| {
        let mut defaults = PersistedUiState::default_for_workspace(config.workspace_path.clone());
        defaults.history_deep_depth = config.history_deep_depth;
        defaults
    });

    let scan_cache_db_path = config
        .llmon_home
        .join(crate::usage::SCAN_CACHE_DB_FILE_NAME);
    if config.rebuild_cache_on_start {
        clear_scan_cache_files(&scan_cache_db_path)?;
    }
    let mut read_browser = read::build_browser(&config.history_sources)?;
    read_browser.restore_project_state(
        restored_ui_state.history_project_view_mode,
        restored_ui_state.history_deep_depth,
        restored_ui_state.history_selected_projects.clone(),
        restored_ui_state
            .history_explicitly_excluded_projects
            .clone(),
        restored_ui_state.history_expanded_remote_groups.clone(),
    );

    let history_catalog_max_depth = config
        .history_deep_max_depth
        .max(config.history_deep_depth)
        .clamp(1, crate::read::catalog::MAX_DEEP_DEPTH);
    let history_catalog_max_directories =
        crate::read::catalog::max_directories_for_candidates(config.history_catalog_max_candidates);

    // Load a cached HISTORY catalog on startup. Filesystem discovery waits for
    // an explicit user confirmation so normal startup never crawls project roots.
    {
        let evt_tx = evt_tx.clone();
        let sources = config.history_sources.clone();
        let search_roots = config.history_project_roots.clone();
        // Discovery never crawls the harnesses' own log directories.
        let mut excluded_roots = vec![
            config.codex_home.join("sessions"),
            config.llmon_home.clone(),
        ];
        excluded_roots.extend(sources.iter().map(|(_, dir)| dir.clone()));
        let max_depth = history_catalog_max_depth;
        let max_candidates = config.history_catalog_max_candidates;
        let progress_interval_ms = config.history_catalog_scan_budget_ms;
        let cache_db_path = scan_cache_db_path.clone();
        let catalog_cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let cancelled = catalog_cancelled.clone();
            let mut cancel_shutdown_rx = shutdown_rx.clone();
            tokio::spawn(async move {
                if !*cancel_shutdown_rx.borrow() {
                    let _ = cancel_shutdown_rx.changed().await;
                }
                cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
            });
        }
        let mut catalog_refresh_rx = catalog_refresh_rx;
        let mut shutdown_rx = shutdown_rx.clone();
        let initial_strict = read_browser.strict_catalog_clone();
        tokio::spawn(async move {
            let initial_cache_path = cache_db_path.clone();
            let initial_cache = tokio::task::spawn_blocking(move || {
                crate::read::catalog::load_catalog_cache(&initial_cache_path)
            })
            .await;
            if let Ok(Ok(Some(snapshot))) = initial_cache {
                let _ = evt_tx
                    .send(AppEvent::HistoryCatalogUpdated {
                        strict: initial_strict,
                        snapshot,
                        from_cache: true,
                    })
                    .await;
            }
            let scan_config = crate::read::catalog::CatalogScanConfig {
                sources,
                search_roots,
                excluded_roots,
                max_depth,
                max_candidates,
                progress_interval_ms,
                cache_db_path,
                cancelled: catalog_cancelled,
            };
            let mut catch_up = false;
            let mut reuse_cached_repositories = false;
            loop {
                if !catch_up {
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        received = catalog_refresh_rx.recv() => {
                            if received.is_none() { break; }
                        }
                    }
                    reuse_cached_repositories = false;
                }
                let progress_tx = evt_tx.clone();
                let scan_config = scan_config.clone();
                let scan_cancelled = scan_config.cancelled.clone();
                let reuse_repositories = reuse_cached_repositories;
                let result = tokio::task::spawn_blocking(move || {
                    let strict = crate::read::build_catalogs(&scan_config.sources)?;
                    let report_progress = |progress| {
                        let _ =
                            progress_tx.blocking_send(AppEvent::HistoryCatalogProgress(progress));
                    };
                    let snapshot = if reuse_repositories {
                        crate::read::catalog::continue_project_catalog(
                            &scan_config,
                            &strict,
                            report_progress,
                        )?
                    } else {
                        crate::read::catalog::scan_project_catalog(
                            &scan_config,
                            &strict,
                            report_progress,
                        )?
                    };
                    Ok::<_, anyhow::Error>((strict, snapshot))
                })
                .await
                .unwrap_or_else(|error| Err(anyhow!("project catalog task failed: {error}")));
                match result {
                    Ok((strict, snapshot)) => {
                        catch_up = snapshot.sessions_scanned < snapshot.sessions_total;
                        reuse_cached_repositories = catch_up;
                        if evt_tx
                            .send(AppEvent::HistoryCatalogUpdated {
                                strict,
                                snapshot,
                                from_cache: false,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) => {
                        if scan_cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        catch_up = false;
                        reuse_cached_repositories = false;
                        if evt_tx
                            .send(AppEvent::HistoryCatalogFailed(error.to_string()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
    }

    // Spawn usage worker: one snapshot per harness on each refresh.
    {
        let evt_tx = evt_tx.clone();
        let mut harness_homes = vec![(crate::harness::Harness::Codex, config.codex_home.clone())];
        if let Some(claude_dir) = config.claude_dir.clone() {
            harness_homes.push((crate::harness::Harness::Claude, claude_dir));
        }
        if let Some(dir) = config.antigravity_dir.clone() {
            harness_homes.push((crate::harness::Harness::Antigravity, dir));
        }
        if let Some(dir) = config.grok_dir.clone() {
            harness_homes.push((crate::harness::Harness::Grok, dir));
        }
        let workspace_path = restored_ui_state.workspace_path.clone();
        let scan_cache_db_path = scan_cache_db_path.clone();
        let usage_days = config.usage_days;
        let usage_scan_limits = config.usage_scan_limits;
        let sync_options = crate::usage::SyncOptions {
            export: config.sync.is_some(),
        };
        let refresh = Duration::from_secs(config.refresh_usage_secs);
        let mut usage_refresh_rx = usage_refresh_rx;
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut first_run = true;
            let mut rapid_catch_up = false;
            let mut previous_scan_progress: Vec<Option<(usize, u64)>> =
                vec![None; harness_homes.len()];
            loop {
                if !first_run {
                    let wait = if rapid_catch_up {
                        Duration::from_millis(75)
                    } else {
                        refresh
                    };
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        _ = tokio::time::sleep(wait) => {}
                        recv = usage_refresh_rx.recv() => {
                            if recv.is_none() { break; }
                        }
                    }
                }
                first_run = false;
                rapid_catch_up = false;
                for (index, (harness, home)) in harness_homes.iter().enumerate() {
                    let harness = *harness;
                    let snapshot = tokio::task::spawn_blocking({
                        let home = home.clone();
                        let workspace_path = workspace_path.clone();
                        let scan_cache_db_path = scan_cache_db_path.clone();
                        let sync_options = sync_options.clone();
                        move || {
                            crate::usage::compute_snapshot_with(
                                harness,
                                usage_days,
                                &home,
                                workspace_path.as_deref(),
                                usage_scan_limits,
                                Some(scan_cache_db_path.as_path()),
                                &sync_options,
                            )
                        }
                    })
                    .await
                    .unwrap_or_else(|err| Err(anyhow!("usage snapshot task failed: {err}")));

                    // Keep filling a fresh/incomplete cache without waiting for the
                    // normal refresh. Stop the rapid loop as soon as no harness makes
                    // file-level progress; an unresolved fork must not cause a CPU spin.
                    if snapshot.as_ref().is_ok_and(|current| {
                        should_continue_scan_catch_up(
                            current.scan_pending_files,
                            current.scan_indexed_files,
                            current.scan_processed_bytes,
                            previous_scan_progress[index],
                        )
                    }) {
                        rapid_catch_up = true;
                    }
                    previous_scan_progress[index] = snapshot
                        .as_ref()
                        .ok()
                        .map(|current| (current.scan_indexed_files, current.scan_processed_bytes));
                    if evt_tx
                        .send(AppEvent::UsageUpdated(harness, snapshot))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        });
    }

    // Spawn the sync publisher (distributed mode, opt-in): it writes this
    // machine's file into the sync folder when new usage is queued.
    let sync_state = config.sync.clone().map(|settings| {
        let (tx, mut rx) = watch::channel::<Option<std::sync::Arc<crate::sync::SyncFile>>>(None);
        let evt_tx = evt_tx.clone();
        let mut shutdown_rx = shutdown_rx.clone();
        let worker_settings = settings.clone();
        tokio::spawn(async move {
            // Fingerprint and time of the last file written.
            let mut last: Option<(u64, Instant)> = None;
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    changed = rx.changed() => {
                        if changed.is_err() { break; }
                    }
                }
                let Some(file) = rx.borrow_and_update().clone() else {
                    continue;
                };
                let fingerprint = crate::sync::content_fingerprint(&file);
                if last.is_some_and(|(previous, at)| {
                    previous == fingerprint && at.elapsed() < SYNC_HEARTBEAT
                }) {
                    continue;
                }
                let settings = worker_settings.clone();
                let result =
                    tokio::task::spawn_blocking(move || crate::sync::publish(&settings, &file))
                        .await
                        .unwrap_or_else(|error| Err(anyhow!("sync publish task failed: {error}")));
                if result.is_ok() {
                    last = Some((fingerprint, Instant::now()));
                }
                if evt_tx.send(AppEvent::SyncPublished(result)).await.is_err() {
                    break;
                }
            }
        });
        let expected_harnesses = 1
            + usize::from(config.claude_dir.is_some())
            + usize::from(config.antigravity_dir.is_some())
            + usize::from(config.grok_dir.is_some());
        SyncState::new(settings, tx, expected_harnesses)
    });

    // Spawn the peers reader (distributed mode): it polls the sync folder
    // for the other machines' files and reports when they changed.
    if let Some(settings) = config.sync.clone() {
        let evt_tx = evt_tx.clone();
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let cache =
                std::sync::Arc::new(std::sync::Mutex::new(crate::sync::PeerCache::default()));
            let mut last_scan: Option<crate::sync::PeerScan> = None;
            let mut last_error: Option<String> = None;
            loop {
                let result = tokio::task::spawn_blocking({
                    let settings = settings.clone();
                    let cache = cache.clone();
                    move || {
                        let mut cache = cache
                            .lock()
                            .map_err(|_| anyhow!("the peer cache is unavailable"))?;
                        crate::sync::read_peers(&settings, &mut cache)
                    }
                })
                .await
                .unwrap_or_else(|error| Err(anyhow!("sync read task failed: {error}")));
                // Report changes only; a recovery after an error is a change.
                let report = match result {
                    Ok(scan) => {
                        let recovered = last_error.take().is_some();
                        let changed = !last_scan
                            .as_ref()
                            .is_some_and(|previous| previous.unchanged_from(&scan));
                        if recovered || changed {
                            last_scan = Some(scan.clone());
                            Some(Ok(scan))
                        } else {
                            None
                        }
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        if last_error.as_deref() == Some(text.as_str()) {
                            None
                        } else {
                            last_error = Some(text);
                            Some(Err(error))
                        }
                    }
                };
                if let Some(report) = report {
                    if evt_tx.send(AppEvent::PeersUpdated(report)).await.is_err() {
                        break;
                    }
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(SYNC_POLL) => {}
                }
            }
        });
    }

    // Spawn the Claude Code limits worker.
    {
        let evt_tx = evt_tx.clone();
        let mode = config.claude_limits_mode;
        let llmon_home = config.llmon_home.clone();
        let claude_dir = config.claude_dir.clone();
        let refresh = Duration::from_secs(config.refresh_limits_secs);
        // The status-line snapshot only changes while Claude Code runs. Once
        // it is stale, `claude -p /usage` is asked now and then; a fresh
        // snapshot pauses that again.
        let mut fallback = config
            .claude_usage_poll
            .filter(|_| mode == ClaudeLimitsMode::StatusLine)
            .map(|interval| {
                crate::providers::claude::limits::usage_cmd::Fallback::new(
                    config.claude_bin.clone(),
                    config.llmon_home.clone(),
                    interval,
                )
            });
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let interval = match mode {
                ClaudeLimitsMode::Off => {
                    let _ = evt_tx
                        .send(AppEvent::ClaudeLimitsUnavailable {
                            message: "Claude Code limits disabled (--claude-limits off)."
                                .to_string(),
                            is_error: false,
                        })
                        .await;
                    return;
                }
                // The snapshot is a small local file that changes while Claude
                // Code runs, so it is read often.
                ClaudeLimitsMode::StatusLine => Duration::from_secs(10),
                ClaudeLimitsMode::OAuth => refresh.max(Duration::from_secs(
                    crate::providers::claude::limits::oauth::MIN_REFRESH_SECS,
                )),
            };
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            loop {
                let llmon_home = llmon_home.clone();
                let claude_dir = claude_dir.clone();
                let mut poller = fallback.take();
                let cancel_poll = cancel.clone();
                let mut task = tokio::task::spawn_blocking(move || {
                    let events = match mode {
                        ClaudeLimitsMode::StatusLine => {
                            let now_unix = crate::providers::claude::limits::unix_now();
                            let status = crate::providers::claude::limits::statusline::load(
                                &llmon_home,
                                now_unix,
                            );
                            match poller.as_mut() {
                                Some(poller) => {
                                    let tick = poller.tick(
                                        status,
                                        now_unix,
                                        Instant::now(),
                                        |bin, cwd| {
                                            crate::providers::claude::limits::usage_cmd::fetch(
                                                bin,
                                                cwd,
                                                &cancel_poll,
                                            )
                                        },
                                    );
                                    let mut events = Vec::new();
                                    if let Some(error) = tick.error {
                                        events.push(AppEvent::ClaudeLimitsPollError(error));
                                    }
                                    events.push(status_line_event(tick.limits));
                                    events
                                }
                                None => vec![status_line_event(status)],
                            }
                        }
                        ClaudeLimitsMode::OAuth => vec![match claude_dir {
                            Some(claude_dir) => AppEvent::ClaudeLimitsUpdated(
                                crate::providers::claude::limits::oauth::fetch(&claude_dir),
                            ),
                            None => AppEvent::ClaudeLimitsUnavailable {
                                message: "Claude Code config directory not found.".to_string(),
                                is_error: true,
                            },
                        }],
                        ClaudeLimitsMode::Off => vec![AppEvent::ClaudeLimitsUnavailable {
                            message: String::new(),
                            is_error: false,
                        }],
                    };
                    (events, poller)
                });
                let result = tokio::select! {
                    result = &mut task => result,
                    _ = shutdown_rx.changed() => {
                        // A running `claude` is stopped, so quitting never waits for it.
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                };
                let Ok((events, poller)) = result else { return };
                fallback = poller;
                for event in events {
                    if evt_tx.send(event).await.is_err() {
                        return;
                    }
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    _ = tokio::time::sleep(interval) => {}
                }
            }
        });
    }

    // Spawn the reader of the Antigravity quota: a small private file that
    // `llmon agy-statusline` rewrites while `agy` runs. Nothing is sent
    // anywhere, and `agy` is never started.
    {
        let evt_tx = evt_tx.clone();
        let llmon_home = config.llmon_home.clone();
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let home = llmon_home.clone();
                let result = tokio::task::spawn_blocking(move || {
                    crate::providers::antigravity::statusline::load(
                        &home,
                        crate::providers::claude::limits::unix_now(),
                    )
                })
                .await;
                let Ok(result) = result else { return };
                if evt_tx
                    .send(AppEvent::AntigravityLimitsUpdated(result))
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                }
            }
        });
    }

    // Spawn limits worker (Codex app-server).
    {
        let evt_tx = evt_tx.clone();
        let codex_bin = config.codex_bin.clone();
        let app_server_bin = config.app_server_bin.clone();
        let live_limits_mode = config.live_limits_mode;
        let cwd = config.cwd.clone();
        let refresh = Duration::from_secs(config.refresh_limits_secs);
        let mut limits_refresh_rx = limits_refresh_rx;
        let mut limit_reset_rx = limit_reset_rx;
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if live_limits_mode == LiveLimitsMode::Off {
                let _ = evt_tx
                    .send(AppEvent::AccountApiUnavailable {
                        message: "Codex account API disabled (--live-limits off).".to_string(),
                        is_error: false,
                    })
                    .await;
                return;
            }

            let Some(app_server) =
                crate::providers::codex::rpc::resolve_app_server_command(codex_bin, app_server_bin)
            else {
                let _ = evt_tx
                    .send(AppEvent::AccountApiUnavailable {
                        message: missing_app_server_message().to_string(),
                        is_error: live_limits_mode == LiveLimitsMode::On,
                    })
                    .await;
                return;
            };
            let app_server_is_explicit = app_server.is_explicit();

            let rpc = match CodexRpc::spawn(app_server, cwd).await {
                Ok(rpc) => rpc,
                Err(err) => {
                    let _ = evt_tx
                        .send(AppEvent::AccountApiUnavailable {
                            message: err.to_string(),
                            is_error: live_limits_mode == LiveLimitsMode::On
                                || app_server_is_explicit,
                        })
                        .await;
                    return;
                }
            };

            let mut interval = tokio::time::interval(refresh);
            // Immediate first poll
            let first = rpc.read_account_rate_limits().await;
            if evt_tx.send(AppEvent::LimitsUpdated(first)).await.is_err() {
                rpc.kill().await;
                return;
            }
            let first = rpc.read_account_usage().await;
            if evt_tx
                .send(AppEvent::AccountUsageUpdated(first))
                .await
                .is_err()
            {
                rpc.kill().await;
                return;
            }
            interval.tick().await;
            loop {
                let wake = tokio::select! {
                    _ = shutdown_rx.changed() => {
                        LimitsWake::Stop
                    }
                    _ = interval.tick() => {
                        LimitsWake::Poll
                    }
                    recv = limits_refresh_rx.recv() => {
                        if recv.is_none() {
                            LimitsWake::Stop
                        } else {
                            LimitsWake::Poll
                        }
                    }
                    recv = limit_reset_rx.recv() => {
                        match recv {
                            Some(idempotency_key) => LimitsWake::ConsumeReset(idempotency_key),
                            None => LimitsWake::Stop,
                        }
                    }
                    notification = rpc.recv_notification() => {
                        match notification {
                            Some(value)
                                if crate::providers::codex::rpc::is_account_rate_limits_updated_notification(&value) =>
                            {
                                LimitsWake::Poll
                            }
                            Some(_) => continue,
                            None => LimitsWake::Stop,
                        }
                    }
                };
                match wake {
                    LimitsWake::Stop => {
                        rpc.kill().await;
                        break;
                    }
                    LimitsWake::ConsumeReset(idempotency_key) => {
                        let result = rpc
                            .consume_account_rate_limit_reset_credit(&idempotency_key)
                            .await;
                        if evt_tx
                            .send(AppEvent::LimitResetConsumed(result))
                            .await
                            .is_err()
                        {
                            rpc.kill().await;
                            break;
                        }
                    }
                    LimitsWake::Poll => {}
                }
                let res = rpc.read_account_rate_limits().await;
                if evt_tx.send(AppEvent::LimitsUpdated(res)).await.is_err() {
                    rpc.kill().await;
                    break;
                }
                let res = rpc.read_account_usage().await;
                if evt_tx
                    .send(AppEvent::AccountUsageUpdated(res))
                    .await
                    .is_err()
                {
                    rpc.kill().await;
                    break;
                }
            }
        });
    }

    // Spawn input reader.
    {
        let input_tx = input_tx.clone();
        let shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let shutdown_rx = shutdown_rx;
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                let event = tokio::task::spawn_blocking(|| {
                    let timeout = Duration::from_millis(100);
                    if crossterm::event::poll(timeout).ok()? {
                        crossterm::event::read().ok()
                    } else {
                        None
                    }
                })
                .await
                .ok()
                .flatten();

                let Some(event) = event else { continue };

                if input_tx.send(event).await.is_err() {
                    break;
                }
            }
        });
    }

    let mut state = AppState {
        active_screen: if config.start_in_read_screen {
            ActiveScreen::Read
        } else {
            ActiveScreen::Usage
        },
        metric: restored_ui_state.metric,
        range: restored_ui_state.range,
        usage_zone: restored_ui_state.usage_zone,
        orientation: restored_ui_state.orientation,
        api_stat_grouping: restored_ui_state.api_stat_grouping,
        api_stat_graph: restored_ui_state.api_stat_graph,
        api_stat_orientation: restored_ui_state.api_stat_orientation,
        usage_period_offset: 0,
        usage_visible_periods: 0,
        usage_total_periods: 0,
        usage_scroll_area: None,
        cost_projects: ratatui::widgets::ListState::default(),
        cost_project_count: 0,
        cost_projects_area: None,
        api_stat_period_offset: 0,
        api_stat_visible_periods: 0,
        api_stat_total_periods: 0,
        api_stat_scroll_area: None,
        activity_project_limit: restored_ui_state.activity_project_limit,
        activity_week_offset: 0,
        activity_visible_weeks: 0,
        activity_total_weeks: crate::usage::ACTIVITY_TIMELINE_WEEKS,
        activity_scroll_area: None,
        show_help: false,
        workspace_path: restored_ui_state.workspace_path.clone(),
        no_sessions_confirm_open: false,
        no_sessions_confirm_dismissed: restored_ui_state.no_sessions_confirm_dismissed,
        quit_confirm_open: false,
        quit_confirm_yes_selected: false,
        quit_dont_ask_again: false,
        skip_quit_confirmation: restored_ui_state.skip_quit_confirmation,
        quit_preference_prompt: None,
        history_project_roots: config.history_project_roots.clone(),
        history_catalog_max_depth,
        history_catalog_max_directories,
        history_catalog_config_path: config.llmon_home.join("config.json"),
        history_catalog_scan_prompt: false,
        display_style: restored_ui_state.display_style,
        harness_themes: restored_ui_state.harness_themes,
        bar_fill_mode: restored_ui_state.bar_fill_mode,
        system_locale: config.system_locale.clone(),
        mouse_position: None,
        ui_hit_targets: Vec::new(),
        harness_view: restored_ui_state.harness_view,
        harness_page: restored_ui_state.harness_page,
        sync: sync_state,
        machine_scope: restored_ui_state.machine_scope,
        usage_focus: restored_ui_state.usage_focus,
        models_range: restored_ui_state.models_range,
        cost_range: restored_ui_state.cost_range,
        top_models_range: restored_ui_state.top_models_range,
        pricing: config.pricing.clone(),
        codex_usage: None,
        codex_usage_updated_at: None,
        codex_usage_error: None,
        claude_usage: None,
        claude_usage_updated_at: None,
        claude_usage_error: None,
        antigravity_usage: None,
        antigravity_usage_updated_at: None,
        antigravity_usage_error: None,
        grok_usage: None,
        grok_usage_updated_at: None,
        grok_usage_error: None,
        claude_limits: None,
        claude_limits_updated_at: None,
        antigravity_limits: None,
        antigravity_limits_error: None,
        claude_limits_error: None,
        claude_limits_notice: None,
        claude_limits_poll_error: None,
        claude_limits_mode: config.claude_limits_mode,
        limits: None,
        limits_updated_at: None,
        limits_error: None,
        limits_notice: None,
        limits_enabled: true,
        limit_reset_confirm_open: false,
        limit_reset_confirm_yes_selected: false,
        limit_reset_in_flight: false,
        limit_reset_cooldown_until: restored_ui_state
            .limit_reset_cooldown_until
            .filter(|until| *until > unix_time_seconds()),
        limit_reset_notice: None,
        limit_reset_error: None,
        account_usage: None,
        account_usage_updated_at: None,
        account_usage_error: None,
        account_usage_notice: None,
        account_usage_enabled: true,
        read_browser,
    };

    // Initial draw.
    terminal.draw(|f| crate::ui::render(f, &mut state))?;

    let mut last_observed_ui_state = PersistedUiState::from_app_state(&state);
    let mut last_saved_ui_state = last_observed_ui_state.clone();
    let mut state_changed_at: Option<Instant> = None;

    loop {
        let mut dirty = false;

        tokio::select! {
            input = input_rx.recv() => {
                if let Some(input) = input {
                    match handle_input_event(
                        &mut state,
                        input,
                        &usage_refresh_tx,
                        &limits_refresh_tx,
                        &limit_reset_tx,
                        &catalog_refresh_tx,
                        &config.llmon_home,
                    )? {
                        InputOutcome::Continue(should_redraw) => {
                            dirty |= should_redraw;
                        }
                        InputOutcome::Quit => {
                            let _ = shutdown_tx.send(true);
                            break;
                        }
                    }
                }
            }
            evt = evt_rx.recv() => {
                if let Some(evt) = evt {
                    dirty |= handle_app_event(&mut state, evt);
                }
            }
            _ = tokio::time::sleep(IDLE_UI_TICK) => {
                // Relative-time labels change at one-second resolution while idle.
                dirty = true;
            }
        }

        queue_sync_publish(&mut state);
        if dirty {
            terminal.draw(|f| crate::ui::render(f, &mut state))?;
        }

        let current_ui_state = PersistedUiState::from_app_state(&state);
        if current_ui_state != last_observed_ui_state {
            last_observed_ui_state = current_ui_state.clone();
            state_changed_at = Some(Instant::now());
        }
        if current_ui_state != last_saved_ui_state
            && state_changed_at
                .map(|changed_at| changed_at.elapsed() >= STATE_SAVE_DEBOUNCE)
                .unwrap_or(true)
        {
            let _ = save_persisted_ui_state(&config.llmon_home, &current_ui_state);
            last_saved_ui_state = current_ui_state;
        }
    }

    let final_ui_state = PersistedUiState::from_app_state(&state);
    let _ = save_persisted_ui_state(&config.llmon_home, &final_ui_state);

    Ok(())
}

fn should_continue_scan_catch_up(
    pending_files: usize,
    indexed_files: usize,
    processed_bytes: u64,
    previous: Option<(usize, u64)>,
) -> bool {
    pending_files > 0
        && previous.is_none_or(|(files, bytes)| indexed_files > files || processed_bytes > bytes)
}

fn clear_scan_cache_files(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut candidate_os = path.as_os_str().to_os_string();
        candidate_os.push(suffix);
        let candidate = PathBuf::from(candidate_os);

        let meta = match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("Unable to inspect scan cache file {}", candidate.display())
                });
            }
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            anyhow::bail!(
                "Refusing to rebuild cache: symlink is not allowed ({})",
                candidate.display()
            );
        }
        if !ft.is_file() {
            anyhow::bail!(
                "Refusing to rebuild cache: expected regular file ({})",
                candidate.display()
            );
        }
        std::fs::remove_file(&candidate)
            .with_context(|| format!("Unable to remove scan cache file {}", candidate.display()))?;
    }

    Ok(())
}

fn new_limit_reset_idempotency_key() -> String {
    let sequence = LIMIT_RESET_ATTEMPT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("llmon-{}-{nanos}-{sequence}", std::process::id())
}

fn begin_limit_reset(
    state: &mut AppState,
    limit_reset_tx: &mpsc::Sender<String>,
    llmon_home: &Path,
) -> Result<bool> {
    if state.limit_reset_button_state() != LimitResetButtonState::Enabled {
        state.limit_reset_confirm_open = false;
        state.limit_reset_confirm_yes_selected = false;
        return Ok(true);
    }

    state.limit_reset_confirm_open = false;
    state.limit_reset_confirm_yes_selected = false;
    state.limit_reset_in_flight = true;
    state.limit_reset_cooldown_until =
        Some(unix_time_seconds().saturating_add(LIMIT_RESET_COOLDOWN_SECS));
    state.limit_reset_notice = Some("Reset request queued; waiting for Codex.".to_string());
    state.limit_reset_error = None;

    // Persist the safety lock before the irreversible request. If persistence fails, do not
    // consume a credit: an immediate restart could otherwise permit an accidental retry.
    if let Err(error) =
        save_persisted_ui_state(llmon_home, &PersistedUiState::from_app_state(state))
    {
        state.limit_reset_in_flight = false;
        state.limit_reset_cooldown_until = None;
        state.limit_reset_notice = None;
        state.limit_reset_error = Some(format!("Unable to save reset cooldown: {error}"));
        return Ok(true);
    }

    let idempotency_key = new_limit_reset_idempotency_key();
    if let Err(error) = limit_reset_tx.try_send(idempotency_key) {
        state.limit_reset_in_flight = false;
        state.limit_reset_cooldown_until = None;
        state.limit_reset_notice = None;
        state.limit_reset_error = Some(format!("Unable to queue reset request: {error}"));
        let _ = save_persisted_ui_state(llmon_home, &PersistedUiState::from_app_state(state));
    }
    Ok(true)
}

fn handle_limit_reset_confirmation_input(
    state: &mut AppState,
    event: Event,
    limit_reset_tx: &mpsc::Sender<String>,
    llmon_home: &Path,
) -> Result<InputOutcome> {
    let finish = |state: &mut AppState, confirmed: bool| -> Result<InputOutcome> {
        if confirmed {
            begin_limit_reset(state, limit_reset_tx, llmon_home)?;
        } else {
            state.limit_reset_confirm_open = false;
            state.limit_reset_confirm_yes_selected = false;
        }
        Ok(InputOutcome::Continue(true))
    };

    match event {
        Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
            match ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row) {
                Some(UiClickAction::ConfirmLimitReset) => finish(state, true),
                Some(UiClickAction::CancelLimitReset) => finish(state, false),
                _ => Ok(InputOutcome::Continue(false)),
            }
        }
        Event::Key(key) if key.kind == KeyEventKind::Press => match (key.code, key.modifiers) {
            (KeyCode::Char('y'), _) | (KeyCode::Char('Y'), _) => finish(state, true),
            (KeyCode::Enter, _) => finish(state, state.limit_reset_confirm_yes_selected),
            (KeyCode::Left, _) | (KeyCode::Right, _) | (KeyCode::Tab, _) => {
                state.limit_reset_confirm_yes_selected = !state.limit_reset_confirm_yes_selected;
                Ok(InputOutcome::Continue(true))
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => Ok(InputOutcome::Quit),
            (KeyCode::Esc, _)
            | (KeyCode::Char('n'), _)
            | (KeyCode::Char('N'), _)
            | (KeyCode::Char('q'), _)
            | (KeyCode::Char('Q'), _) => finish(state, false),
            _ => Ok(InputOutcome::Continue(false)),
        },
        Event::Resize(_, _) => Ok(InputOutcome::Continue(true)),
        _ => Ok(InputOutcome::Continue(false)),
    }
}

fn handle_input_event(
    state: &mut AppState,
    event: Event,
    usage_refresh_tx: &mpsc::Sender<()>,
    limits_refresh_tx: &mpsc::Sender<()>,
    limit_reset_tx: &mpsc::Sender<String>,
    catalog_refresh_tx: &mpsc::Sender<()>,
    llmon_home: &Path,
) -> Result<InputOutcome> {
    if state.history_catalog_scan_prompt {
        return match event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                match ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row) {
                    Some(UiClickAction::ConfirmHistoryCatalogScan) => {
                        state.history_catalog_scan_prompt = false;
                        if catalog_refresh_tx.try_send(()).is_err() {
                            state.read_browser.set_catalog_notice(
                                "Repository discovery is already queued or running.".to_string(),
                            );
                        }
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(UiClickAction::CancelHistoryCatalogScan) => {
                        state.history_catalog_scan_prompt = false;
                        Ok(InputOutcome::Continue(true))
                    }
                    _ => Ok(InputOutcome::Continue(false)),
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    state.history_catalog_scan_prompt = false;
                    if catalog_refresh_tx.try_send(()).is_err() {
                        state.read_browser.set_catalog_notice(
                            "Repository discovery is already queued or running.".to_string(),
                        );
                    }
                    Ok(InputOutcome::Continue(true))
                }
                KeyCode::Esc
                | KeyCode::Char('n')
                | KeyCode::Char('N')
                | KeyCode::Char('q')
                | KeyCode::Char('Q') => {
                    state.history_catalog_scan_prompt = false;
                    Ok(InputOutcome::Continue(true))
                }
                KeyCode::Char('c') if key.modifiers == KeyModifiers::CONTROL => {
                    Ok(InputOutcome::Quit)
                }
                _ => Ok(InputOutcome::Continue(false)),
            },
            Event::Resize(_, _) => Ok(InputOutcome::Continue(true)),
            _ => Ok(InputOutcome::Continue(false)),
        };
    }

    if state.limit_reset_confirm_open {
        return handle_limit_reset_confirmation_input(state, event, limit_reset_tx, llmon_home);
    }

    if let Some(desired_skip_confirmation) = state.quit_preference_prompt {
        return match event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                match ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row) {
                    Some(UiClickAction::ConfirmQuitConfirmationPreference) => {
                        state.skip_quit_confirmation = desired_skip_confirmation;
                        state.quit_preference_prompt = None;
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(UiClickAction::CancelQuitConfirmationPreference) => {
                        state.quit_preference_prompt = None;
                        Ok(InputOutcome::Continue(true))
                    }
                    _ => Ok(InputOutcome::Continue(false)),
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => match (key.code, key.modifiers) {
                (KeyCode::Char('y'), _) | (KeyCode::Char('Y'), _) => {
                    state.skip_quit_confirmation = desired_skip_confirmation;
                    state.quit_preference_prompt = None;
                    Ok(InputOutcome::Continue(true))
                }
                (KeyCode::Char('c'), KeyModifiers::CONTROL) => Ok(InputOutcome::Quit),
                (KeyCode::Enter, _)
                | (KeyCode::Esc, _)
                | (KeyCode::Char('n'), _)
                | (KeyCode::Char('N'), _)
                | (KeyCode::Char('q'), _)
                | (KeyCode::Char('Q'), _) => {
                    state.quit_preference_prompt = None;
                    Ok(InputOutcome::Continue(true))
                }
                _ => Ok(InputOutcome::Continue(false)),
            },
            Event::Resize(_, _) => Ok(InputOutcome::Continue(true)),
            _ => Ok(InputOutcome::Continue(false)),
        };
    }

    if state.quit_confirm_open {
        return match event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                match ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row) {
                    Some(UiClickAction::ConfirmQuit) => {
                        state.skip_quit_confirmation = state.quit_dont_ask_again;
                        Ok(InputOutcome::Quit)
                    }
                    Some(UiClickAction::CancelQuit) => {
                        state.quit_confirm_open = false;
                        state.quit_confirm_yes_selected = false;
                        state.quit_dont_ask_again = false;
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(UiClickAction::ToggleQuitDontAskAgain) => {
                        state.quit_dont_ask_again = !state.quit_dont_ask_again;
                        Ok(InputOutcome::Continue(true))
                    }
                    _ => Ok(InputOutcome::Continue(false)),
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                match quit_confirmation_command(
                    key.code,
                    key.modifiers,
                    state.quit_confirm_yes_selected,
                ) {
                    Some(QuitConfirmationCommand::Confirm) => {
                        state.skip_quit_confirmation = state.quit_dont_ask_again;
                        Ok(InputOutcome::Quit)
                    }
                    Some(QuitConfirmationCommand::QuitImmediately) => Ok(InputOutcome::Quit),
                    Some(QuitConfirmationCommand::ToggleDontAskAgain) => {
                        state.quit_dont_ask_again = !state.quit_dont_ask_again;
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(QuitConfirmationCommand::SelectYes) => {
                        state.quit_confirm_yes_selected = true;
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(QuitConfirmationCommand::SelectNo) => {
                        state.quit_confirm_yes_selected = false;
                        Ok(InputOutcome::Continue(true))
                    }
                    Some(QuitConfirmationCommand::Cancel) => {
                        state.quit_confirm_open = false;
                        state.quit_confirm_yes_selected = false;
                        state.quit_dont_ask_again = false;
                        Ok(InputOutcome::Continue(true))
                    }
                    None => Ok(InputOutcome::Continue(false)),
                }
            }
            Event::Resize(_, _) => Ok(InputOutcome::Continue(true)),
            _ => Ok(InputOutcome::Continue(false)),
        };
    }

    if let Event::Mouse(mouse) = &event {
        let mouse_position = Some((mouse.column, mouse.row));
        let mouse_moved = state.mouse_position != mouse_position;
        state.mouse_position = mouse_position;

        if state.show_help || state.no_sessions_confirm_open {
            return Ok(InputOutcome::Continue(false));
        }
        let wheel_direction = match mouse.kind {
            MouseEventKind::ScrollUp => Some(true),
            MouseEventKind::ScrollDown => Some(false),
            _ => None,
        };
        if let Some(older) = wheel_direction {
            if state.active_screen == ActiveScreen::Read
                && ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row)
                    == Some(UiClickAction::HistoryDepthWheel)
            {
                let changed = state
                    .read_browser
                    .change_deep_depth(if older { 1 } else { -1 });
                return Ok(InputOutcome::Continue(changed));
            }
            let changed = match state.active_screen {
                ActiveScreen::Cost
                    if state
                        .cost_projects_area
                        .is_some_and(|area| rect_contains(area, mouse.column, mouse.row)) =>
                {
                    move_cost_project_selection(state, if older { -1 } else { 1 })
                }
                ActiveScreen::Usage
                    if state
                        .usage_scroll_area
                        .is_some_and(|area| rect_contains(area, mouse.column, mouse.row)) =>
                {
                    let command = if older {
                        UsageCommand::ScrollOlder
                    } else {
                        UsageCommand::ScrollNewer
                    };
                    handle_usage_command(state, command, usage_refresh_tx, limits_refresh_tx)
                }
                ActiveScreen::Activity
                    if state
                        .activity_scroll_area
                        .is_some_and(|area| rect_contains(area, mouse.column, mouse.row)) =>
                {
                    let command = if older {
                        ActivityCommand::ScrollOlder
                    } else {
                        ActivityCommand::ScrollNewer
                    };
                    handle_activity_command(state, command, usage_refresh_tx, limits_refresh_tx)
                }
                ActiveScreen::ApiStat
                    if state
                        .api_stat_scroll_area
                        .is_some_and(|area| rect_contains(area, mouse.column, mouse.row)) =>
                {
                    let command = if older {
                        ApiStatCommand::ScrollOlder
                    } else {
                        ApiStatCommand::ScrollNewer
                    };
                    handle_api_stat_command(state, command, limits_refresh_tx)
                }
                _ => false,
            };
            if changed {
                return Ok(InputOutcome::Continue(true));
            }
        }
        if matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left)
        ) {
            if let Some(action) = ui_click_action_at(&state.ui_hit_targets, mouse.column, mouse.row)
            {
                if action == UiClickAction::ConfirmQuit
                    || (action == UiClickAction::PromptQuit && state.skip_quit_confirmation)
                {
                    return Ok(InputOutcome::Quit);
                }
                let changed = apply_ui_click_action(state, action);
                return Ok(InputOutcome::Continue(changed));
            }
        }
        if mouse.kind == MouseEventKind::Moved {
            return Ok(InputOutcome::Continue(mouse_moved));
        }
    }

    if let Event::Key(key) = &event {
        if key.kind != KeyEventKind::Press {
            return Ok(InputOutcome::Continue(false));
        }

        match (key.code, key.modifiers) {
            (KeyCode::Char('q'), _) | (KeyCode::Char('Q'), _) => {
                if state.skip_quit_confirmation {
                    return Ok(InputOutcome::Quit);
                }
                state.quit_confirm_open = true;
                state.quit_confirm_yes_selected = false;
                state.quit_dont_ask_again = false;
                return Ok(InputOutcome::Continue(true));
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => return Ok(InputOutcome::Quit),
            (KeyCode::Char('s'), _) | (KeyCode::Char('S'), _) | (KeyCode::F(2), _) => {
                state.active_screen = next_screen_on_page(state.active_screen, state.harness_page);
                return Ok(InputOutcome::Continue(true));
            }
            (KeyCode::Char('0'), _)
            | (KeyCode::Char('1'), _)
            | (KeyCode::Char('2'), _)
            | (KeyCode::F(3), _) => {
                let page = match key.code {
                    KeyCode::Char('0') => HarnessPage::All,
                    KeyCode::Char('1') => HarnessPage::First,
                    KeyCode::Char('2') => HarnessPage::Second,
                    _ => state.harness_page.next(),
                };
                return Ok(InputOutcome::Continue(state.set_harness_page(page)));
            }
            (KeyCode::Char('n'), _) | (KeyCode::Char('N'), _) => {
                state.display_style = state.display_style.toggled();
                return Ok(InputOutcome::Continue(true));
            }
            (KeyCode::Char('m'), _) | (KeyCode::Char('M'), _) if state.sync.is_some() => {
                state.cycle_machine_scope();
                return Ok(InputOutcome::Continue(true));
            }
            (KeyCode::Char('c'), _) | (KeyCode::Char('C'), _) => {
                let harness = state.focused_harness();
                let theme = state.harness_themes.get(harness).cycled();
                state.harness_themes.set(harness, theme);
                return Ok(InputOutcome::Continue(true));
            }
            (KeyCode::Char('r'), _) | (KeyCode::F(5), _)
                if state.active_screen == ActiveScreen::Read =>
            {
                return Ok(InputOutcome::Continue(request_history_catalog_scan(state)));
            }
            (KeyCode::Char('h'), _) | (KeyCode::Char('H'), _)
                if state.active_screen == ActiveScreen::Read =>
            {
                state.harness_view = state.harness_view.next(state.harness_page);
                return Ok(InputOutcome::Continue(true));
            }
            _ => {}
        }
    }

    if matches!(event, Event::Resize(_, _)) {
        state.mouse_position = None;
        return Ok(InputOutcome::Continue(true));
    }

    match state.active_screen {
        ActiveScreen::Usage => {
            let Some(command) = map_event_to_usage_cmd(event) else {
                return Ok(InputOutcome::Continue(false));
            };
            let dirty = handle_usage_command(state, command, usage_refresh_tx, limits_refresh_tx);
            Ok(InputOutcome::Continue(dirty))
        }
        ActiveScreen::Models | ActiveScreen::Cost => {
            let Some(command) = map_event_to_range_screen_cmd(event) else {
                return Ok(InputOutcome::Continue(false));
            };
            let dirty =
                handle_range_screen_command(state, command, usage_refresh_tx, limits_refresh_tx);
            Ok(InputOutcome::Continue(dirty))
        }
        ActiveScreen::Activity => {
            let Some(command) = map_event_to_activity_cmd(event) else {
                return Ok(InputOutcome::Continue(false));
            };
            let dirty =
                handle_activity_command(state, command, usage_refresh_tx, limits_refresh_tx);
            Ok(InputOutcome::Continue(dirty))
        }
        ActiveScreen::ApiStat => {
            let Some(command) = map_event_to_api_stat_cmd(event) else {
                return Ok(InputOutcome::Continue(false));
            };
            let dirty = handle_api_stat_command(state, command, limits_refresh_tx);
            Ok(InputOutcome::Continue(dirty))
        }
        ActiveScreen::LimitResets => {
            let Some(command) = map_event_to_limit_reset_cmd(event) else {
                return Ok(InputOutcome::Continue(false));
            };
            let dirty = handle_limit_reset_command(state, command, limits_refresh_tx);
            Ok(InputOutcome::Continue(dirty))
        }
        ActiveScreen::Read => Ok(InputOutcome::Continue(read::tui::handle_event(
            &mut state.read_browser,
            event,
        )?)),
    }
}

fn quit_confirmation_command(
    code: KeyCode,
    modifiers: KeyModifiers,
    yes_selected: bool,
) -> Option<QuitConfirmationCommand> {
    if code == KeyCode::Char('c') && modifiers == KeyModifiers::CONTROL {
        return Some(QuitConfirmationCommand::QuitImmediately);
    }

    match code {
        KeyCode::Left => Some(QuitConfirmationCommand::SelectYes),
        KeyCode::Right => Some(QuitConfirmationCommand::SelectNo),
        KeyCode::Enter if yes_selected => Some(QuitConfirmationCommand::Confirm),
        KeyCode::Enter => Some(QuitConfirmationCommand::Cancel),
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(QuitConfirmationCommand::Confirm),
        KeyCode::Char(' ') => Some(QuitConfirmationCommand::ToggleDontAskAgain),
        KeyCode::Esc
        | KeyCode::Char('n')
        | KeyCode::Char('N')
        | KeyCode::Char('q')
        | KeyCode::Char('Q') => Some(QuitConfirmationCommand::Cancel),
        _ => None,
    }
}

fn ui_click_action_at(targets: &[UiHitTarget], column: u16, row: u16) -> Option<UiClickAction> {
    targets
        .iter()
        .find(|target| target.contains(column, row))
        .map(|target| target.action)
}

fn request_history_catalog_scan(state: &mut AppState) -> bool {
    if state.history_project_roots.is_empty() {
        state.read_browser.set_catalog_notice(format!(
            "Repository discovery is disabled. Add history_project_roots to {}.",
            state.history_catalog_config_path.display()
        ));
        return true;
    }
    state.history_catalog_scan_prompt = true;
    true
}

fn rect_contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x
        && column < area.x.saturating_add(area.width)
        && row >= area.y
        && row < area.y.saturating_add(area.height)
}

fn apply_ui_click_action(state: &mut AppState, action: UiClickAction) -> bool {
    match action {
        UiClickAction::SetScreen(screen) => {
            let changed = state.active_screen != screen;
            state.active_screen = screen;
            changed
        }
        UiClickAction::SetHarnessPage(page) => state.set_harness_page(page),
        UiClickAction::SetHarnessView(view) => {
            let changed = state.harness_view != view;
            state.harness_view = view;
            changed
        }
        UiClickAction::SetDisplayStyle(style) => {
            let changed = state.display_style != style;
            state.display_style = style;
            changed
        }
        UiClickAction::SetAccentTheme(theme) => {
            let harness = state.focused_harness();
            state.harness_themes.set(harness, theme)
        }
        UiClickAction::SetUsageFocus(harness) => {
            let changed = state.usage_focus != harness;
            state.usage_focus = harness;
            changed
        }
        UiClickAction::SetModelsRange(range) => {
            let changed = state.models_range != range;
            state.models_range = range;
            changed
        }
        UiClickAction::SetCostRange(range) => {
            let changed = state.cost_range != range;
            state.cost_range = range;
            changed
        }
        UiClickAction::SetTopModelsRange(range) => {
            let changed = state.top_models_range != range;
            state.top_models_range = range;
            changed
        }
        UiClickAction::SetMachineScope(scope) => {
            let changed = state.machine_scope != scope;
            state.machine_scope = scope;
            changed
        }
        UiClickAction::SelectCostProject(index) => {
            let changed = state.cost_projects.selected() != Some(index);
            state.cost_projects.select(Some(index));
            changed
        }
        UiClickAction::ToggleBarFillMode => {
            state.bar_fill_mode = state.bar_fill_mode.toggled();
            true
        }
        UiClickAction::SetHistoryProjectMode(mode) => state.read_browser.set_project_mode(mode),
        UiClickAction::ConfirmHistoryCatalogScan | UiClickAction::CancelHistoryCatalogScan => false,
        UiClickAction::DecreaseHistoryDepth => state.read_browser.change_deep_depth(-1),
        UiClickAction::IncreaseHistoryDepth => state.read_browser.change_deep_depth(1),
        UiClickAction::HistoryDepthWheel => false,
        UiClickAction::SetMetric(metric) => {
            let changed = state.metric != metric;
            state.metric = metric;
            changed
        }
        UiClickAction::SetRange(range) => {
            let changed = state.range != range;
            state.range = range;
            if changed {
                state.usage_period_offset = 0;
            }
            changed
        }
        UiClickAction::SetUsageZone(zone) => {
            let changed = state.usage_zone != zone;
            state.usage_zone = zone;
            if changed {
                state.usage_period_offset = 0;
            }
            changed
        }
        UiClickAction::SetOrientation(orientation) => {
            let changed = state.orientation != orientation;
            state.orientation = orientation;
            if changed {
                state.usage_period_offset = 0;
            }
            changed
        }
        UiClickAction::SetApiStatGrouping(grouping) => {
            let changed = state.api_stat_grouping != grouping;
            state.api_stat_grouping = grouping;
            if changed {
                state.api_stat_period_offset = 0;
            }
            changed
        }
        UiClickAction::SetApiStatGraph(graph) => {
            let changed = state.api_stat_graph != graph;
            state.api_stat_graph = graph;
            if changed {
                state.api_stat_period_offset = 0;
            }
            changed
        }
        UiClickAction::SetApiStatOrientation(orientation) => {
            let changed = state.api_stat_orientation != orientation;
            state.api_stat_orientation = orientation;
            if changed {
                state.api_stat_period_offset = 0;
            }
            changed
        }
        UiClickAction::ScrollUsageOlder => scroll_usage_periods(state, 1, true),
        UiClickAction::ScrollUsageNewer => scroll_usage_periods(state, 1, false),
        UiClickAction::SetUsageScrollOffset(offset) => {
            let next = offset.min(
                state
                    .usage_total_periods
                    .saturating_sub(state.usage_visible_periods),
            );
            let changed = state.usage_period_offset != next;
            state.usage_period_offset = next;
            changed
        }
        UiClickAction::ScrollApiStatOlder => scroll_api_stat_periods(state, 1, true),
        UiClickAction::ScrollApiStatNewer => scroll_api_stat_periods(state, 1, false),
        UiClickAction::SetApiStatScrollOffset(offset) => {
            let next = offset.min(
                state
                    .api_stat_total_periods
                    .saturating_sub(state.api_stat_visible_periods),
            );
            let changed = state.api_stat_period_offset != next;
            state.api_stat_period_offset = next;
            changed
        }
        UiClickAction::ScrollActivityOlder => scroll_activity_weeks(state, 1, true),
        UiClickAction::ScrollActivityNewer => scroll_activity_weeks(state, 1, false),
        UiClickAction::SetActivityScrollOffset(offset) => {
            let next = offset.min(
                state
                    .activity_total_weeks
                    .saturating_sub(state.activity_visible_weeks),
            );
            let changed = state.activity_week_offset != next;
            state.activity_week_offset = next;
            changed
        }
        UiClickAction::DecreaseProjects => {
            let next = state
                .activity_project_limit
                .saturating_sub(1)
                .max(MIN_ACTIVITY_PROJECT_LIMIT);
            let changed = next != state.activity_project_limit;
            state.activity_project_limit = next;
            changed
        }
        UiClickAction::IncreaseProjects => {
            let next = state
                .activity_project_limit
                .saturating_add(1)
                .min(MAX_ACTIVITY_PROJECT_LIMIT);
            let changed = next != state.activity_project_limit;
            state.activity_project_limit = next;
            changed
        }
        UiClickAction::PromptLimitReset => {
            if state.limit_reset_button_state() != LimitResetButtonState::Enabled {
                return false;
            }
            state.limit_reset_confirm_open = true;
            state.limit_reset_confirm_yes_selected = false;
            true
        }
        UiClickAction::ConfirmLimitReset | UiClickAction::CancelLimitReset => false,
        UiClickAction::PromptQuit => {
            state.quit_confirm_open = true;
            state.quit_confirm_yes_selected = false;
            state.quit_dont_ask_again = false;
            true
        }
        UiClickAction::CancelQuit => {
            state.quit_confirm_open = false;
            state.quit_confirm_yes_selected = false;
            state.quit_dont_ask_again = false;
            true
        }
        UiClickAction::ConfirmQuit => {
            state.skip_quit_confirmation = state.quit_dont_ask_again;
            false
        }
        UiClickAction::ToggleQuitDontAskAgain => {
            state.quit_dont_ask_again = !state.quit_dont_ask_again;
            true
        }
        UiClickAction::PromptQuitConfirmationPreference => {
            state.quit_preference_prompt = Some(!state.skip_quit_confirmation);
            true
        }
        UiClickAction::ConfirmQuitConfirmationPreference => {
            if let Some(desired_skip_confirmation) = state.quit_preference_prompt.take() {
                state.skip_quit_confirmation = desired_skip_confirmation;
            }
            true
        }
        UiClickAction::CancelQuitConfirmationPreference => {
            state.quit_preference_prompt = None;
            true
        }
    }
}

fn map_event_to_usage_cmd(event: Event) -> Option<UsageCommand> {
    match event {
        Event::Key(key) => {
            if key.kind != KeyEventKind::Press {
                return None;
            }
            match (key.code, key.modifiers) {
                (KeyCode::Char('r'), _) | (KeyCode::F(5), _) => Some(UsageCommand::RefreshAll),
                (KeyCode::Tab, _) => Some(UsageCommand::ToggleMetric),
                (KeyCode::Char('g'), _)
                | (KeyCode::Char('G'), _)
                | (KeyCode::Char('w'), _)
                | (KeyCode::Char('W'), _) => Some(UsageCommand::ToggleRange),
                (KeyCode::Char('d'), _) | (KeyCode::Char('D'), _) => {
                    Some(UsageCommand::CycleTopModelsRange)
                }
                (KeyCode::Char('z'), _) | (KeyCode::Char('Z'), _) | (KeyCode::F(6), _) => {
                    Some(UsageCommand::ToggleZone)
                }
                (KeyCode::Char('f'), _) => Some(UsageCommand::ToggleOrientation),
                (KeyCode::Left, _) | (KeyCode::Up, _) => Some(UsageCommand::ScrollOlder),
                (KeyCode::Right, _) | (KeyCode::Down, _) => Some(UsageCommand::ScrollNewer),
                (KeyCode::PageUp, _) => Some(UsageCommand::PageOlder),
                (KeyCode::PageDown, _) => Some(UsageCommand::PageNewer),
                (KeyCode::Home, _) => Some(UsageCommand::ScrollOldest),
                (KeyCode::End, _) => Some(UsageCommand::ScrollNewest),
                (KeyCode::Char('h'), _) | (KeyCode::Char('H'), _) => {
                    Some(UsageCommand::CycleHarnessView)
                }
                (KeyCode::Char('x'), _) | (KeyCode::Char('X'), _) => {
                    Some(UsageCommand::SwitchUsageFocus)
                }
                (KeyCode::Char('?'), _) => Some(UsageCommand::ToggleHelp),
                (KeyCode::Enter, _) => Some(UsageCommand::ConfirmContinue),
                (KeyCode::Char('y'), _) | (KeyCode::Char('Y'), _) => {
                    Some(UsageCommand::ConfirmContinue)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn map_event_to_activity_cmd(event: Event) -> Option<ActivityCommand> {
    match event {
        Event::Key(key) => {
            if key.kind != KeyEventKind::Press {
                return None;
            }
            match (key.code, key.modifiers) {
                (KeyCode::Char('r'), _) | (KeyCode::F(5), _) => Some(ActivityCommand::RefreshAll),
                (KeyCode::Tab, _) => Some(ActivityCommand::ToggleMetric),
                (KeyCode::Char('+'), _) | (KeyCode::Char('='), _) | (KeyCode::Char(']'), _) => {
                    Some(ActivityCommand::IncreaseProjects)
                }
                (KeyCode::Char('-'), _) | (KeyCode::Char('['), _) => {
                    Some(ActivityCommand::DecreaseProjects)
                }
                (KeyCode::Left, _) => Some(ActivityCommand::ScrollOlder),
                (KeyCode::Right, _) => Some(ActivityCommand::ScrollNewer),
                (KeyCode::PageUp, _) => Some(ActivityCommand::PageOlder),
                (KeyCode::PageDown, _) => Some(ActivityCommand::PageNewer),
                (KeyCode::Home, _) => Some(ActivityCommand::ScrollOldest),
                (KeyCode::End, _) => Some(ActivityCommand::ScrollNewest),
                (KeyCode::Char('h'), _) | (KeyCode::Char('H'), _) => {
                    Some(ActivityCommand::CycleHarnessView)
                }
                (KeyCode::Char('?'), _) => Some(ActivityCommand::ToggleHelp),
                _ => None,
            }
        }
        _ => None,
    }
}

fn map_event_to_limit_reset_cmd(event: Event) -> Option<LimitResetCommand> {
    match event {
        Event::Key(key) => {
            if key.kind != KeyEventKind::Press {
                return None;
            }
            match (key.code, key.modifiers) {
                (KeyCode::Char('r'), _) | (KeyCode::F(5), _) => {
                    Some(LimitResetCommand::RefreshLimits)
                }
                (KeyCode::Char('?'), _) => Some(LimitResetCommand::ToggleHelp),
                _ => None,
            }
        }
        _ => None,
    }
}

fn map_event_to_api_stat_cmd(event: Event) -> Option<ApiStatCommand> {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press => match (key.code, key.modifiers) {
            (KeyCode::Char('r'), _) | (KeyCode::F(5), _) => Some(ApiStatCommand::Refresh),
            (KeyCode::Char('g'), _) | (KeyCode::Char('G'), _) => {
                Some(ApiStatCommand::ToggleGrouping)
            }
            (KeyCode::Char('b'), _) | (KeyCode::Char('B'), _) => Some(ApiStatCommand::ToggleGraph),
            (KeyCode::Char('f'), _) | (KeyCode::Char('F'), _) => {
                Some(ApiStatCommand::ToggleOrientation)
            }
            (KeyCode::Left, _) | (KeyCode::Up, _) => Some(ApiStatCommand::ScrollOlder),
            (KeyCode::Right, _) | (KeyCode::Down, _) => Some(ApiStatCommand::ScrollNewer),
            (KeyCode::PageUp, _) => Some(ApiStatCommand::PageOlder),
            (KeyCode::PageDown, _) => Some(ApiStatCommand::PageNewer),
            (KeyCode::Home, _) => Some(ApiStatCommand::ScrollOldest),
            (KeyCode::End, _) => Some(ApiStatCommand::ScrollNewest),
            (KeyCode::Char('?'), _) => Some(ApiStatCommand::ToggleHelp),
            _ => None,
        },
        _ => None,
    }
}

fn handle_usage_command(
    state: &mut AppState,
    cmd: UsageCommand,
    usage_refresh_tx: &mpsc::Sender<()>,
    limits_refresh_tx: &mpsc::Sender<()>,
) -> bool {
    if state.no_sessions_confirm_open {
        match cmd {
            UsageCommand::ConfirmContinue => {
                state.no_sessions_confirm_open = false;
                state.no_sessions_confirm_dismissed = true;
                return true;
            }
            _ => return false,
        }
    }
    match cmd {
        UsageCommand::ToggleHelp => {
            state.show_help = !state.show_help;
            true
        }
        UsageCommand::ConfirmContinue => false,
        UsageCommand::ToggleMetric => {
            state.metric = match state.metric {
                UsageMetric::Tokens => UsageMetric::Time,
                UsageMetric::Time => UsageMetric::Runs,
                UsageMetric::Runs => UsageMetric::Tokens,
            };
            true
        }
        UsageCommand::ToggleRange => {
            state.range = state.range.toggled();
            state.usage_period_offset = 0;
            true
        }
        UsageCommand::CycleTopModelsRange => {
            state.top_models_range = state.top_models_range.cycled_with_today();
            true
        }
        UsageCommand::ToggleZone => {
            state.usage_zone = state.usage_zone.toggled();
            state.usage_period_offset = 0;
            true
        }
        UsageCommand::ToggleOrientation => {
            state.orientation = match state.orientation {
                ChartOrientation::Horizontal => ChartOrientation::Vertical,
                ChartOrientation::Vertical => ChartOrientation::Horizontal,
            };
            state.usage_period_offset = 0;
            true
        }
        UsageCommand::ScrollOlder => scroll_usage_periods(state, 1, true),
        UsageCommand::ScrollNewer => scroll_usage_periods(state, 1, false),
        UsageCommand::PageOlder => {
            scroll_usage_periods(state, state.usage_visible_periods.max(1), true)
        }
        UsageCommand::PageNewer => {
            scroll_usage_periods(state, state.usage_visible_periods.max(1), false)
        }
        UsageCommand::ScrollOldest => {
            let next = state
                .usage_total_periods
                .saturating_sub(state.usage_visible_periods);
            let changed = state.usage_period_offset != next;
            state.usage_period_offset = next;
            changed
        }
        UsageCommand::ScrollNewest => {
            let changed = state.usage_period_offset != 0;
            state.usage_period_offset = 0;
            changed
        }
        UsageCommand::CycleHarnessView => {
            state.harness_view = state.harness_view.next(state.harness_page);
            true
        }
        UsageCommand::SwitchUsageFocus => {
            if state.harness_view != HarnessView::Combined {
                return false;
            }
            let list = state.harness_page.slice();
            let position = list
                .iter()
                .position(|harness| *harness == state.usage_focus)
                .map_or(0, |position| (position + 1) % list.len());
            state.usage_focus = list[position];
            true
        }
        UsageCommand::RefreshAll => {
            let _ = usage_refresh_tx.try_send(());
            let _ = limits_refresh_tx.try_send(());
            true
        }
    }
}

fn scroll_usage_periods(state: &mut AppState, amount: usize, older: bool) -> bool {
    let next = scrolled_period_offset(
        state.usage_period_offset,
        state.usage_total_periods,
        state.usage_visible_periods,
        amount,
        older,
    );
    let changed = next != state.usage_period_offset;
    state.usage_period_offset = next;
    changed
}

fn scrolled_period_offset(
    current: usize,
    total: usize,
    visible: usize,
    amount: usize,
    older: bool,
) -> usize {
    let max_offset = total.saturating_sub(visible);
    if older {
        current.saturating_add(amount).min(max_offset)
    } else {
        current.saturating_sub(amount)
    }
}

fn map_event_to_range_screen_cmd(event: Event) -> Option<RangeScreenCommand> {
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Char('r') | KeyCode::F(5) => Some(RangeScreenCommand::Refresh),
        KeyCode::Char('d') | KeyCode::Char('D') => Some(RangeScreenCommand::CycleRange),
        KeyCode::Char('h') | KeyCode::Char('H') => Some(RangeScreenCommand::CycleHarnessView),
        KeyCode::Char('?') => Some(RangeScreenCommand::ToggleHelp),
        KeyCode::Up | KeyCode::Char('k') => Some(RangeScreenCommand::MoveProjectSelection(-1)),
        KeyCode::Down | KeyCode::Char('j') => Some(RangeScreenCommand::MoveProjectSelection(1)),
        KeyCode::PageUp => Some(RangeScreenCommand::MoveProjectSelection(-10)),
        KeyCode::PageDown => Some(RangeScreenCommand::MoveProjectSelection(10)),
        KeyCode::Home => Some(RangeScreenCommand::FirstProject),
        KeyCode::End => Some(RangeScreenCommand::LastProject),
        _ => None,
    }
}

/// Moves the BY PROJECT selection on the COST screen, within its rows.
fn move_cost_project_selection(state: &mut AppState, delta: isize) -> bool {
    if state.active_screen != ActiveScreen::Cost || state.cost_project_count == 0 {
        return false;
    }
    let last = state.cost_project_count - 1;
    let current = state.cost_projects.selected().unwrap_or(0).min(last);
    let next = current.saturating_add_signed(delta).min(last);
    state.cost_projects.select(Some(next));
    next != current
}

fn handle_range_screen_command(
    state: &mut AppState,
    cmd: RangeScreenCommand,
    usage_refresh_tx: &mpsc::Sender<()>,
    limits_refresh_tx: &mpsc::Sender<()>,
) -> bool {
    match cmd {
        RangeScreenCommand::Refresh => {
            let _ = usage_refresh_tx.try_send(());
            let _ = limits_refresh_tx.try_send(());
            true
        }
        RangeScreenCommand::CycleRange => {
            let range = match state.active_screen {
                ActiveScreen::Models => &mut state.models_range,
                _ => &mut state.cost_range,
            };
            *range = range.cycled();
            true
        }
        RangeScreenCommand::CycleHarnessView => {
            state.harness_view = state.harness_view.next(state.harness_page);
            true
        }
        RangeScreenCommand::ToggleHelp => {
            state.show_help = !state.show_help;
            true
        }
        RangeScreenCommand::MoveProjectSelection(delta) => {
            move_cost_project_selection(state, delta)
        }
        RangeScreenCommand::FirstProject => move_cost_project_selection(state, isize::MIN),
        RangeScreenCommand::LastProject => move_cost_project_selection(state, isize::MAX),
    }
}

fn handle_activity_command(
    state: &mut AppState,
    cmd: ActivityCommand,
    usage_refresh_tx: &mpsc::Sender<()>,
    limits_refresh_tx: &mpsc::Sender<()>,
) -> bool {
    match cmd {
        ActivityCommand::ToggleHelp => {
            state.show_help = !state.show_help;
            true
        }
        ActivityCommand::CycleHarnessView => {
            state.harness_view = state.harness_view.next(state.harness_page);
            state.activity_week_offset = 0;
            true
        }
        ActivityCommand::ToggleMetric => {
            state.metric = match state.metric {
                UsageMetric::Tokens => UsageMetric::Time,
                UsageMetric::Time => UsageMetric::Runs,
                UsageMetric::Runs => UsageMetric::Tokens,
            };
            true
        }
        ActivityCommand::IncreaseProjects => {
            let next = state
                .activity_project_limit
                .saturating_add(1)
                .min(MAX_ACTIVITY_PROJECT_LIMIT);
            let changed = next != state.activity_project_limit;
            state.activity_project_limit = next;
            changed
        }
        ActivityCommand::DecreaseProjects => {
            let next = state
                .activity_project_limit
                .saturating_sub(1)
                .max(MIN_ACTIVITY_PROJECT_LIMIT);
            let changed = next != state.activity_project_limit;
            state.activity_project_limit = next;
            changed
        }
        ActivityCommand::ScrollOlder => scroll_activity_weeks(state, 1, true),
        ActivityCommand::ScrollNewer => scroll_activity_weeks(state, 1, false),
        ActivityCommand::PageOlder => {
            scroll_activity_weeks(state, state.activity_visible_weeks.max(1), true)
        }
        ActivityCommand::PageNewer => {
            scroll_activity_weeks(state, state.activity_visible_weeks.max(1), false)
        }
        ActivityCommand::ScrollOldest => {
            let next = state
                .activity_total_weeks
                .saturating_sub(state.activity_visible_weeks);
            let changed = next != state.activity_week_offset;
            state.activity_week_offset = next;
            changed
        }
        ActivityCommand::ScrollNewest => {
            let changed = state.activity_week_offset != 0;
            state.activity_week_offset = 0;
            changed
        }
        ActivityCommand::RefreshAll => {
            let _ = usage_refresh_tx.try_send(());
            let _ = limits_refresh_tx.try_send(());
            true
        }
    }
}

fn scroll_activity_weeks(state: &mut AppState, amount: usize, older: bool) -> bool {
    let max_offset = state
        .activity_total_weeks
        .saturating_sub(state.activity_visible_weeks);
    let next = if older {
        state
            .activity_week_offset
            .saturating_add(amount)
            .min(max_offset)
    } else {
        state.activity_week_offset.saturating_sub(amount)
    };
    let changed = next != state.activity_week_offset;
    state.activity_week_offset = next;
    changed
}

fn handle_limit_reset_command(
    state: &mut AppState,
    cmd: LimitResetCommand,
    limits_refresh_tx: &mpsc::Sender<()>,
) -> bool {
    match cmd {
        LimitResetCommand::ToggleHelp => {
            state.show_help = !state.show_help;
            true
        }
        LimitResetCommand::RefreshLimits => {
            let _ = limits_refresh_tx.try_send(());
            true
        }
    }
}

fn handle_api_stat_command(
    state: &mut AppState,
    cmd: ApiStatCommand,
    account_refresh_tx: &mpsc::Sender<()>,
) -> bool {
    match cmd {
        ApiStatCommand::ToggleHelp => {
            state.show_help = !state.show_help;
            true
        }
        ApiStatCommand::Refresh => {
            let _ = account_refresh_tx.try_send(());
            true
        }
        ApiStatCommand::ToggleGrouping => {
            if state.api_stat_graph == ApiStatGraph::Heat {
                return false;
            }
            state.api_stat_grouping = state.api_stat_grouping.toggled();
            state.api_stat_period_offset = 0;
            true
        }
        ApiStatCommand::ToggleGraph => {
            state.api_stat_graph = match state.api_stat_graph {
                ApiStatGraph::Bars => ApiStatGraph::Heat,
                ApiStatGraph::Heat => ApiStatGraph::Bars,
            };
            state.api_stat_period_offset = 0;
            true
        }
        ApiStatCommand::ToggleOrientation => {
            if state.api_stat_graph == ApiStatGraph::Heat {
                return false;
            }
            state.api_stat_orientation = match state.api_stat_orientation {
                ChartOrientation::Vertical => ChartOrientation::Horizontal,
                ChartOrientation::Horizontal => ChartOrientation::Vertical,
            };
            state.api_stat_period_offset = 0;
            true
        }
        ApiStatCommand::ScrollOlder => scroll_api_stat_periods(state, 1, true),
        ApiStatCommand::ScrollNewer => scroll_api_stat_periods(state, 1, false),
        ApiStatCommand::PageOlder => {
            scroll_api_stat_periods(state, state.api_stat_visible_periods.max(1), true)
        }
        ApiStatCommand::PageNewer => {
            scroll_api_stat_periods(state, state.api_stat_visible_periods.max(1), false)
        }
        ApiStatCommand::ScrollOldest => {
            let next = state
                .api_stat_total_periods
                .saturating_sub(state.api_stat_visible_periods);
            let changed = state.api_stat_period_offset != next;
            state.api_stat_period_offset = next;
            changed
        }
        ApiStatCommand::ScrollNewest => {
            let changed = state.api_stat_period_offset != 0;
            state.api_stat_period_offset = 0;
            changed
        }
    }
}

fn scroll_api_stat_periods(state: &mut AppState, amount: usize, older: bool) -> bool {
    let next = scrolled_period_offset(
        state.api_stat_period_offset,
        state.api_stat_total_periods,
        state.api_stat_visible_periods,
        amount,
        older,
    );
    let changed = next != state.api_stat_period_offset;
    state.api_stat_period_offset = next;
    changed
}

/// The remote sessions of each machine.
fn sessions_by_machine(
    sessions: &[crate::read::scan::SessionSummary],
) -> BTreeMap<crate::sync::PeerKey, std::sync::Arc<Vec<crate::read::scan::SessionSummary>>> {
    let mut by_machine: BTreeMap<crate::sync::PeerKey, Vec<crate::read::scan::SessionSummary>> =
        BTreeMap::new();
    for session in sessions {
        if let Some(remote) = session.remote.as_ref() {
            by_machine
                .entry(crate::sync::PeerKey::of(&remote.machine_id))
                .or_default()
                .push(session.clone());
        }
    }
    by_machine
        .into_iter()
        .map(|(key, sessions)| (key, std::sync::Arc::new(sessions)))
        .collect()
}

fn handle_app_event(state: &mut AppState, evt: AppEvent) -> bool {
    match evt {
        AppEvent::PeersUpdated(result) => {
            if let Some(sync) = state.sync.as_mut() {
                match result {
                    Ok(scan) => {
                        sync.apply_scan(scan);
                        // A machine that is gone (its file removed, or now
                        // ignored) cannot stay selected. Only a real read
                        // decides this: before the first one, the saved
                        // choice waits.
                        if let MachineScope::Peer(key) = state.machine_scope {
                            if !sync.peers.iter().any(|peer| peer.machine.key() == key) {
                                state.machine_scope = MachineScope::All;
                            }
                        }
                    }
                    // The last machines read stay, next to the error.
                    Err(error) => sync.read_error = Some(format!("{error:#}")),
                }
            }
            refresh_merged_usage(state);
            true
        }
        AppEvent::SyncPublished(result) => {
            if let Some(sync) = state.sync.as_mut() {
                match result {
                    Ok(_) => {
                        sync.last_published_at = Some(Instant::now());
                        sync.error = None;
                    }
                    Err(error) => sync.error = Some(format!("{error:#}")),
                }
            }
            true
        }
        AppEvent::UsageUpdated(crate::harness::Harness::Codex, res) => {
            match res {
                Ok(snapshot) => {
                    if let Some(sync) = state.sync.as_mut() {
                        sync.note_usage(Harness::Codex, snapshot.export.clone());
                    }
                    if state.workspace_path.is_some()
                        && !state.no_sessions_confirm_dismissed
                        && snapshot.matched_session_files == 0
                    {
                        state.no_sessions_confirm_open = true;
                    }
                    state.codex_usage = Some(std::sync::Arc::new(snapshot));
                    state.codex_usage_error = None;
                    state.codex_usage_updated_at = Some(Instant::now());
                    refresh_merged_usage(state);
                }
                Err(err) => {
                    state.codex_usage_error = Some(err.to_string());
                }
            }
            true
        }
        AppEvent::UsageUpdated(crate::harness::Harness::Claude, res) => {
            match res {
                Ok(snapshot) => {
                    if let Some(sync) = state.sync.as_mut() {
                        sync.note_usage(Harness::Claude, snapshot.export.clone());
                    }
                    state.claude_usage = Some(std::sync::Arc::new(snapshot));
                    state.claude_usage_error = None;
                    state.claude_usage_updated_at = Some(Instant::now());
                    refresh_merged_usage(state);
                }
                Err(err) => {
                    state.claude_usage_error = Some(err.to_string());
                }
            }
            true
        }
        AppEvent::UsageUpdated(harness @ (Harness::Antigravity | Harness::Grok), res) => {
            match res {
                Ok(snapshot) => {
                    if let Some(sync) = state.sync.as_mut() {
                        sync.note_usage(harness, snapshot.export.clone());
                    }
                    let snapshot = Some(std::sync::Arc::new(snapshot));
                    let now = Some(Instant::now());
                    if harness == Harness::Grok {
                        state.grok_usage = snapshot;
                        state.grok_usage_error = None;
                        state.grok_usage_updated_at = now;
                    } else {
                        state.antigravity_usage = snapshot;
                        state.antigravity_usage_error = None;
                        state.antigravity_usage_updated_at = now;
                    }
                    refresh_merged_usage(state);
                }
                Err(err) => {
                    if harness == Harness::Grok {
                        state.grok_usage_error = Some(err.to_string());
                    } else {
                        state.antigravity_usage_error = Some(err.to_string());
                    }
                }
            }
            true
        }
        AppEvent::ClaudeLimitsUpdated(res) => {
            match res {
                Ok(limits) => {
                    state.claude_limits = Some(limits);
                    state.claude_limits_error = None;
                    state.claude_limits_notice = None;
                    state.claude_limits_updated_at = Some(Instant::now());
                }
                // Keep the last good data next to the error.
                Err(err) => state.claude_limits_error = Some(err.to_string()),
            }
            true
        }
        AppEvent::AntigravityLimitsUpdated(result) => {
            match result {
                Ok(limits) => {
                    state.antigravity_limits = limits;
                    state.antigravity_limits_error = None;
                }
                // Keep the last good data next to the error.
                Err(err) => state.antigravity_limits_error = Some(format!("{err:#}")),
            }
            true
        }
        AppEvent::ClaudeLimitsPollError(error) => {
            state.claude_limits_poll_error = error;
            true
        }
        AppEvent::ClaudeLimitsUnavailable { message, is_error } => {
            state.claude_limits = None;
            if is_error {
                state.claude_limits_error = Some(message);
                state.claude_limits_notice = None;
            } else {
                state.claude_limits_error = None;
                state.claude_limits_notice = Some(message);
            }
            true
        }
        AppEvent::AccountApiUnavailable { message, is_error } => {
            state.limits_enabled = false;
            state.account_usage_enabled = false;
            if is_error {
                state.limits_error = Some(message.clone());
                state.limits_notice = None;
                state.account_usage_error = Some(message);
                state.account_usage_notice = None;
            } else {
                state.limits_error = None;
                state.limits_notice = Some(message.clone());
                state.account_usage_error = None;
                state.account_usage_notice = Some(message);
            }
            true
        }
        AppEvent::LimitsUpdated(res) => {
            match res {
                Ok(limits) => {
                    state.limits_enabled = true;
                    state.limits = Some(limits);
                    state.limits_error = None;
                    state.limits_notice = None;
                    state.limits_updated_at = Some(Instant::now());
                }
                Err(err) => {
                    state.limits_error = Some(err.to_string());
                }
            }
            true
        }
        AppEvent::LimitResetConsumed(res) => {
            state.limit_reset_in_flight = false;
            match res {
                Ok(ResetCreditOutcome::Reset) => {
                    state.limit_reset_notice =
                        Some("Limit reset accepted; refreshing server statistics.".to_string());
                    state.limit_reset_error = None;
                }
                Ok(ResetCreditOutcome::AlreadyRedeemed) => {
                    state.limit_reset_notice = Some(
                        "This reset attempt was already redeemed; refreshing server statistics."
                            .to_string(),
                    );
                    state.limit_reset_error = None;
                }
                Ok(ResetCreditOutcome::NothingToReset) => {
                    state.limit_reset_cooldown_until = None;
                    state.limit_reset_notice =
                        Some("Codex reports that no limit is eligible for reset.".to_string());
                    state.limit_reset_error = None;
                }
                Ok(ResetCreditOutcome::NoCredit) => {
                    state.limit_reset_cooldown_until = None;
                    state.limit_reset_notice =
                        Some("No reset credit is currently available.".to_string());
                    state.limit_reset_error = None;
                }
                Err(error) => {
                    // Keep the cooldown after an ambiguous transport/server failure: the backend
                    // may have consumed the credit even when the response did not arrive.
                    state.limit_reset_notice = None;
                    state.limit_reset_error = Some(format!("Limit reset failed: {error}"));
                }
            }
            true
        }
        AppEvent::AccountUsageUpdated(res) => {
            match res {
                Ok(usage) => {
                    state.account_usage_enabled = true;
                    state.account_usage = Some(usage);
                    state.account_usage_error = None;
                    state.account_usage_notice = None;
                    state.account_usage_updated_at = Some(Instant::now());
                }
                Err(err) => {
                    state.account_usage_error = Some(err.to_string());
                }
            }
            true
        }
        AppEvent::HistoryCatalogProgress(progress) => {
            state.read_browser.set_catalog_progress(progress);
            true
        }
        AppEvent::HistoryCatalogUpdated {
            strict,
            snapshot,
            from_cache,
        } => {
            if from_cache {
                state
                    .read_browser
                    .apply_cached_catalog_snapshot(strict, snapshot);
            } else {
                state.read_browser.apply_catalog_snapshot(strict, snapshot);
            }
            true
        }
        AppEvent::HistoryCatalogFailed(error) => {
            state.read_browser.set_catalog_error(error);
            true
        }
    }
}

fn missing_app_server_message() -> &'static str {
    "Codex App Server not found; usage/history still work. Install Codex CLI or pass --codex-bin/--app-server-bin."
}

#[cfg(test)]
fn load_persisted_ui_state(
    llmon_home: &Path,
    workspace_hint: Option<&Path>,
) -> Result<PersistedUiState> {
    load_persisted_ui_state_with_history_depth(
        llmon_home,
        workspace_hint,
        crate::read::catalog::DEFAULT_DEEP_DEPTH,
    )
}

fn load_persisted_ui_state_with_history_depth(
    llmon_home: &Path,
    workspace_hint: Option<&Path>,
    history_deep_depth: u8,
) -> Result<PersistedUiState> {
    let store = load_or_bootstrap_state_store(llmon_home)?;
    let mut state =
        PersistedUiState::default_for_workspace(workspace_hint.map(|path| path.to_path_buf()));
    state.history_deep_depth = history_deep_depth.clamp(1, crate::read::catalog::MAX_DEEP_DEPTH);

    if let Some(metric_text) = store.global.metric.as_deref() {
        if let Some(metric) = usage_metric_from_store(metric_text) {
            state.metric = metric;
        }
    }
    if let Some(range_text) = store.global.range.as_deref() {
        if let Some(range) = chart_range_from_store(range_text) {
            state.range = range;
        }
    }
    if let Some(zone_text) = store.global.usage_zone.as_deref() {
        if let Some(zone) = usage_zone_from_store(zone_text) {
            state.usage_zone = zone;
        }
    }
    if let Some(orientation_text) = store.global.orientation.as_deref() {
        if let Some(orientation) = chart_orientation_from_store(orientation_text) {
            state.orientation = orientation;
        }
    }
    if let Some(grouping_text) = store.global.api_stat_grouping.as_deref() {
        if let Some(grouping) = api_stat_grouping_from_store(grouping_text) {
            state.api_stat_grouping = grouping;
        }
    }
    if let Some(graph_text) = store.global.api_stat_graph.as_deref() {
        if let Some(graph) = api_stat_graph_from_store(graph_text) {
            state.api_stat_graph = graph;
        }
    }
    if let Some(orientation_text) = store.global.api_stat_orientation.as_deref() {
        if let Some(orientation) = chart_orientation_from_store(orientation_text) {
            state.api_stat_orientation = orientation;
        }
    }
    if let Some(limit) = store.global.activity_project_limit {
        state.activity_project_limit =
            limit.clamp(MIN_ACTIVITY_PROJECT_LIMIT, MAX_ACTIVITY_PROJECT_LIMIT);
    }
    if let Some(style_text) = store.global.display_style.as_deref() {
        if let Some(style) = DisplayStyle::from_store(style_text) {
            state.display_style = style;
        }
    }
    if let Some(theme_text) = store
        .global
        .codex_accent_theme
        .as_deref()
        .or(store.global.accent_theme.as_deref())
    {
        if let Some(theme) = AccentTheme::from_store(theme_text) {
            state.harness_themes.codex = theme;
        }
    }
    if let Some(theme_text) = store.global.claude_accent_theme.as_deref() {
        if let Some(theme) = AccentTheme::from_store(theme_text) {
            state.harness_themes.claude = theme;
        }
    }
    if let Some(theme) = store
        .global
        .antigravity_accent_theme
        .as_deref()
        .and_then(AccentTheme::from_store)
    {
        state.harness_themes.antigravity = theme;
    }
    if let Some(theme) = store
        .global
        .grok_accent_theme
        .as_deref()
        .and_then(AccentTheme::from_store)
    {
        state.harness_themes.grok = theme;
    }
    if let Some(mode_text) = store.global.bar_fill_mode.as_deref() {
        if let Some(mode) = BarFillMode::from_store(mode_text) {
            state.bar_fill_mode = mode;
        }
    }
    if let Some(scope) = store
        .global
        .machine_scope
        .as_deref()
        .and_then(MachineScope::from_store)
    {
        state.machine_scope = scope;
    }
    if let Some(page) = store
        .global
        .harness_page
        .as_deref()
        .and_then(HarnessPage::from_store)
    {
        state.harness_page = page;
    }
    if let Some(view_text) = store.global.harness_view.as_deref() {
        if let Some(view) = HarnessView::from_store(view_text) {
            // A saved view of the other page would show nothing.
            state.harness_view = view.on_page(state.harness_page);
        }
    }
    if let Some(harness) = store
        .global
        .usage_focus
        .as_deref()
        .and_then(Harness::from_key)
    {
        // A chart of the other page is moved to the same position here.
        state.usage_focus = harness.on_page(state.harness_page);
    }
    if let Some(range) = store
        .global
        .models_range
        .as_deref()
        .and_then(DayRange::from_store)
    {
        state.models_range = range;
    }
    if let Some(range) = store
        .global
        .cost_range
        .as_deref()
        .and_then(DayRange::from_store)
    {
        state.cost_range = range;
    }
    if let Some(range) = store
        .global
        .top_models_range
        .as_deref()
        .and_then(DayRange::from_store_with_today)
    {
        state.top_models_range = range;
    }
    state.skip_quit_confirmation = store.global.skip_quit_confirmation;
    state.limit_reset_cooldown_until = store
        .global
        .limit_reset_cooldown_until
        .filter(|until| *until > unix_time_seconds());
    if let Some(mode_text) = store.global.history_project_view_mode.as_deref() {
        if let Some(mode) = crate::read::catalog::ProjectViewMode::from_store(mode_text) {
            state.history_project_view_mode = mode;
        }
    }
    if let Some(depth) = store.global.history_deep_depth {
        state.history_deep_depth = depth.clamp(1, crate::read::catalog::MAX_DEEP_DEPTH);
    }
    state.history_selected_projects = store
        .global
        .history_selected_projects
        .iter()
        .cloned()
        .collect();
    state.history_explicitly_excluded_projects = store
        .global
        .history_explicitly_excluded_projects
        .iter()
        .cloned()
        .collect();
    state.history_expanded_remote_groups = store
        .global
        .history_expanded_remote_groups
        .iter()
        .cloned()
        .collect();

    if let Some(workspace_path) = state.workspace_path.as_ref() {
        let workspace_key = workspace_path.to_string_lossy();
        if let Some(workspace_state) = store.workspaces.get(workspace_key.as_ref()) {
            state.no_sessions_confirm_dismissed = workspace_state.no_sessions_confirm_dismissed;
        }
    }

    Ok(state)
}

fn save_persisted_ui_state(llmon_home: &Path, state: &PersistedUiState) -> Result<()> {
    let mut store = load_or_bootstrap_state_store(llmon_home)?;
    let now = unix_time_seconds();
    let workspace_path_text = state
        .workspace_path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());

    store.global.metric = Some(usage_metric_to_store(state.metric).to_string());
    store.global.range = Some(chart_range_to_store(state.range).to_string());
    store.global.usage_zone = Some(usage_zone_to_store(state.usage_zone).to_string());
    store.global.orientation = Some(chart_orientation_to_store(state.orientation).to_string());
    store.global.api_stat_grouping =
        Some(api_stat_grouping_to_store(state.api_stat_grouping).to_string());
    store.global.api_stat_graph = Some(api_stat_graph_to_store(state.api_stat_graph).to_string());
    store.global.api_stat_orientation =
        Some(chart_orientation_to_store(state.api_stat_orientation).to_string());
    store.global.activity_project_limit = Some(
        state
            .activity_project_limit
            .clamp(MIN_ACTIVITY_PROJECT_LIMIT, MAX_ACTIVITY_PROJECT_LIMIT),
    );
    store.global.display_style = Some(state.display_style.store_value().to_string());
    store.global.codex_accent_theme = Some(state.harness_themes.codex.store_value().to_string());
    store.global.claude_accent_theme = Some(state.harness_themes.claude.store_value().to_string());
    store.global.antigravity_accent_theme =
        Some(state.harness_themes.antigravity.store_value().to_string());
    store.global.grok_accent_theme = Some(state.harness_themes.grok.store_value().to_string());
    store.global.bar_fill_mode = Some(state.bar_fill_mode.store_value().to_string());
    store.global.harness_view = Some(state.harness_view.store_value().to_string());
    store.global.harness_page = Some(state.harness_page.store_value().to_string());
    store.global.machine_scope = Some(state.machine_scope.store_value());
    store.global.usage_focus = Some(state.usage_focus.key().to_string());
    store.global.models_range = Some(state.models_range.store_value().to_string());
    store.global.cost_range = Some(state.cost_range.store_value().to_string());
    store.global.top_models_range = Some(state.top_models_range.store_value().to_string());
    store.global.skip_quit_confirmation = state.skip_quit_confirmation;
    store.global.limit_reset_cooldown_until = state
        .limit_reset_cooldown_until
        .filter(|until| *until > now);
    store.global.history_project_view_mode =
        Some(state.history_project_view_mode.store_value().to_string());
    store.global.history_deep_depth = Some(
        state
            .history_deep_depth
            .clamp(1, crate::read::catalog::MAX_DEEP_DEPTH),
    );
    store.global.history_selected_projects =
        state.history_selected_projects.iter().cloned().collect();
    store.global.history_explicitly_excluded_projects = state
        .history_explicitly_excluded_projects
        .iter()
        .cloned()
        .collect();
    store.global.history_expanded_remote_groups = state
        .history_expanded_remote_groups
        .iter()
        .cloned()
        .collect();
    store.global.last_workspace_path = workspace_path_text.clone();
    store.global.updated_at = now;

    if let Some(workspace_path_text) = workspace_path_text {
        store.workspaces.insert(
            workspace_path_text,
            StoredWorkspaceState {
                no_sessions_confirm_dismissed: state.no_sessions_confirm_dismissed,
                updated_at: now,
            },
        );
    }

    write_state_store(llmon_home, &store)
}

fn load_or_bootstrap_state_store(llmon_home: &Path) -> Result<StateStore> {
    let store_path = llmon_home.join(STATE_STORE_FILE_NAME);
    if !store_path.exists() {
        return Ok(StateStore::default());
    }
    crate::storage::enforce_private_file_if_exists(&store_path)?;
    let bytes = std::fs::read(&store_path)
        .with_context(|| format!("Unable to read state store {}", store_path.display()))?;
    let store = serde_json::from_slice::<StateStore>(&bytes)
        .with_context(|| format!("Unable to parse state store {}", store_path.display()))?;
    if store.schema_version > STATE_STORE_SCHEMA_VERSION {
        anyhow::bail!(
            "Unsupported llmon state schema version: {} (maximum {})",
            store.schema_version,
            STATE_STORE_SCHEMA_VERSION
        );
    }
    let mut store = store;
    store.schema_version = STATE_STORE_SCHEMA_VERSION;
    Ok(store)
}

fn write_state_store(llmon_home: &Path, store: &StateStore) -> Result<()> {
    let store_path = llmon_home.join(STATE_STORE_FILE_NAME);
    let encoded = serde_json::to_vec_pretty(store)
        .with_context(|| format!("Unable to encode state store {}", store_path.display()))?;
    crate::storage::write_private_file(&store_path, &encoded)?;
    Ok(())
}

fn usage_metric_to_store(metric: UsageMetric) -> &'static str {
    match metric {
        UsageMetric::Tokens => "tokens",
        UsageMetric::Time => "time",
        UsageMetric::Runs => "runs",
    }
}

fn usage_metric_from_store(value: &str) -> Option<UsageMetric> {
    match value {
        "tokens" => Some(UsageMetric::Tokens),
        "time" => Some(UsageMetric::Time),
        "runs" => Some(UsageMetric::Runs),
        _ => None,
    }
}

fn chart_range_to_store(range: ChartRange) -> &'static str {
    match range {
        ChartRange::Day => "day",
        ChartRange::Week => "week",
        ChartRange::Month => "month",
    }
}

fn chart_range_from_store(value: &str) -> Option<ChartRange> {
    match value {
        "day" => Some(ChartRange::Day),
        "week" => Some(ChartRange::Week),
        "month" => Some(ChartRange::Month),
        _ => None,
    }
}

fn usage_zone_to_store(zone: UsageZone) -> &'static str {
    match zone {
        UsageZone::Local => "local",
        UsageZone::Utc => "utc",
    }
}

fn usage_zone_from_store(value: &str) -> Option<UsageZone> {
    match value {
        "local" => Some(UsageZone::Local),
        "utc" => Some(UsageZone::Utc),
        _ => None,
    }
}

fn chart_orientation_to_store(orientation: ChartOrientation) -> &'static str {
    match orientation {
        ChartOrientation::Vertical => "vertical",
        ChartOrientation::Horizontal => "horizontal",
    }
}

fn chart_orientation_from_store(value: &str) -> Option<ChartOrientation> {
    match value {
        "vertical" => Some(ChartOrientation::Vertical),
        "horizontal" => Some(ChartOrientation::Horizontal),
        _ => None,
    }
}

fn api_stat_grouping_to_store(grouping: ApiStatGrouping) -> &'static str {
    match grouping {
        ApiStatGrouping::Day => "day",
        ApiStatGrouping::Week => "week",
        ApiStatGrouping::Month => "month",
    }
}

fn api_stat_grouping_from_store(value: &str) -> Option<ApiStatGrouping> {
    match value {
        "day" => Some(ApiStatGrouping::Day),
        "week" => Some(ApiStatGrouping::Week),
        "month" => Some(ApiStatGrouping::Month),
        _ => None,
    }
}

fn api_stat_graph_to_store(graph: ApiStatGraph) -> &'static str {
    match graph {
        ApiStatGraph::Bars => "bars",
        ApiStatGraph::Heat => "heat",
    }
}

fn api_stat_graph_from_store(value: &str) -> Option<ApiStatGraph> {
    match value {
        "bars" => Some(ApiStatGraph::Bars),
        "heat" => Some(ApiStatGraph::Heat),
        _ => None,
    }
}

fn unix_time_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
impl AppState {
    /// Default settings and no data, for render tests.
    pub(crate) fn for_tests() -> Self {
        let defaults = PersistedUiState::default_for_workspace(None);
        let catalog = crate::read::scan::Catalog {
            sessions_dir: PathBuf::from("/sessions"),
            projects: Vec::new(),
            files_scanned: 0,
            files_skipped: 0,
        };
        Self {
            active_screen: ActiveScreen::Usage,
            metric: defaults.metric,
            range: defaults.range,
            usage_zone: defaults.usage_zone,
            orientation: defaults.orientation,
            api_stat_grouping: defaults.api_stat_grouping,
            api_stat_graph: defaults.api_stat_graph,
            api_stat_orientation: defaults.api_stat_orientation,
            usage_period_offset: 0,
            usage_visible_periods: 0,
            usage_total_periods: 0,
            usage_scroll_area: None,
            cost_projects: ratatui::widgets::ListState::default(),
            cost_project_count: 0,
            cost_projects_area: None,
            api_stat_period_offset: 0,
            api_stat_visible_periods: 0,
            api_stat_total_periods: 0,
            api_stat_scroll_area: None,
            activity_project_limit: defaults.activity_project_limit,
            activity_week_offset: 0,
            activity_visible_weeks: 0,
            activity_total_weeks: crate::usage::ACTIVITY_TIMELINE_WEEKS,
            activity_scroll_area: None,
            show_help: false,
            workspace_path: None,
            no_sessions_confirm_open: false,
            no_sessions_confirm_dismissed: false,
            quit_confirm_open: false,
            quit_confirm_yes_selected: false,
            quit_dont_ask_again: false,
            skip_quit_confirmation: false,
            quit_preference_prompt: None,
            history_project_roots: Vec::new(),
            history_catalog_max_depth: crate::read::catalog::DEFAULT_DEEP_DEPTH,
            history_catalog_max_directories: 10_000,
            history_catalog_config_path: PathBuf::from("/llmon-test/config.json"),
            history_catalog_scan_prompt: false,
            display_style: defaults.display_style,
            harness_themes: defaults.harness_themes,
            bar_fill_mode: defaults.bar_fill_mode,
            system_locale: SystemLocale::default(),
            mouse_position: None,
            ui_hit_targets: Vec::new(),
            harness_view: defaults.harness_view,
            // The app starts on the ALL page; most layout tests are about the
            // pair of Codex and Claude.
            harness_page: HarnessPage::First,
            sync: None,
            machine_scope: defaults.machine_scope,
            usage_focus: defaults.usage_focus,
            models_range: defaults.models_range,
            cost_range: defaults.cost_range,
            top_models_range: defaults.top_models_range,
            pricing: crate::pricing::Pricing::default(),
            codex_usage: None,
            codex_usage_updated_at: None,
            codex_usage_error: None,
            claude_usage: None,
            claude_usage_updated_at: None,
            claude_usage_error: None,
            antigravity_usage: None,
            antigravity_usage_updated_at: None,
            antigravity_usage_error: None,
            grok_usage: None,
            grok_usage_updated_at: None,
            grok_usage_error: None,
            claude_limits: None,
            claude_limits_updated_at: None,
            antigravity_limits: None,
            antigravity_limits_error: None,
            claude_limits_error: None,
            claude_limits_notice: None,
            claude_limits_poll_error: None,
            claude_limits_mode: ClaudeLimitsMode::StatusLine,
            limits: None,
            limits_updated_at: None,
            limits_error: None,
            limits_notice: None,
            limits_enabled: true,
            limit_reset_confirm_open: false,
            limit_reset_confirm_yes_selected: false,
            limit_reset_in_flight: false,
            limit_reset_cooldown_until: None,
            limit_reset_notice: None,
            limit_reset_error: None,
            account_usage: None,
            account_usage_updated_at: None,
            account_usage_error: None,
            account_usage_notice: None,
            account_usage_enabled: true,
            read_browser: crate::read::tui::BrowserState::new(catalog),
        }
    }
}

impl AppState {
    pub(crate) fn formatter(&self) -> DisplayFormatter<'_> {
        DisplayFormatter::new(self.display_style, &self.system_locale)
    }

    /// The harness whose theme colors the screen and which the color theme
    /// control edits: the harness of a single USAGE view, the selected chart
    /// of the combined view, and Codex on the other screens, which show only
    /// Codex so far.
    pub(crate) fn focused_harness(&self) -> Harness {
        if !matches!(
            self.active_screen,
            ActiveScreen::Usage
                | ActiveScreen::Models
                | ActiveScreen::Cost
                | ActiveScreen::Activity
                | ActiveScreen::Read
        ) {
            return self.harness_page.slice()[0];
        }
        match self.harness_view.harness() {
            None => self.usage_focus,
            Some(harness) => harness,
        }
    }

    pub(crate) fn accent_colors(&self) -> (Color, Color) {
        self.harness_colors(self.focused_harness())
    }

    pub(crate) fn accent_text_color(&self) -> Color {
        self.harness_themes.get(self.focused_harness()).text_color()
    }

    pub(crate) fn harness_colors(&self, harness: Harness) -> (Color, Color) {
        self.harness_themes.get(harness).colors()
    }

    /// Shows the other pair of harnesses. The view and the selected chart move
    /// to the harness in the same position. Returns whether anything changed.
    pub(crate) fn set_harness_page(&mut self, page: HarnessPage) -> bool {
        if self.harness_page == page {
            return false;
        }
        self.harness_page = page;
        self.harness_view = self.harness_view.on_page(page);
        if !page_has_screen(page, self.active_screen) {
            self.active_screen = ActiveScreen::Usage;
        }
        self.usage_focus = self.usage_focus.on_page(page);
        true
    }

    /// `m`: all PCs, this PC, then each other machine by name, and round again.
    pub(crate) fn cycle_machine_scope(&mut self) {
        let keys: Vec<crate::sync::PeerKey> = self
            .sync
            .as_ref()
            .map(|sync| {
                sync.peers_by_name()
                    .iter()
                    .map(|peer| peer.machine.key())
                    .collect()
            })
            .unwrap_or_default();
        self.machine_scope = match self.machine_scope {
            MachineScope::All => MachineScope::ThisPc,
            MachineScope::ThisPc => keys
                .first()
                .map_or(MachineScope::All, |key| MachineScope::Peer(*key)),
            MachineScope::Peer(current) => match keys.iter().position(|key| *key == current) {
                Some(index) if index + 1 < keys.len() => MachineScope::Peer(keys[index + 1]),
                _ => MachineScope::All,
            },
        };
    }

    /// The usage snapshot of a harness for the selected machine scope: with
    /// the other machines' usage added when the scope is all machines and
    /// there are any, else this machine's alone.
    pub(crate) fn usage_snapshot(
        &self,
        harness: Harness,
    ) -> Option<std::sync::Arc<LocalUsageSnapshot>> {
        match self.machine_scope {
            MachineScope::All => {
                if let Some(all) = self
                    .sync
                    .as_ref()
                    .and_then(|sync| sync.usage_all.get(&harness))
                {
                    return Some(all.clone());
                }
            }
            // Never this machine's snapshot in place of another's: until
            // the machine is read, there is nothing to show.
            MachineScope::Peer(key) => {
                return self
                    .sync
                    .as_ref()
                    .and_then(|sync| sync.usage_peers.get(&(harness, key)))
                    .cloned();
            }
            MachineScope::ThisPc => {}
        }
        self.local_usage_snapshot(harness)
    }

    /// This machine's snapshot of a harness, whatever the machine scope.
    pub(crate) fn local_usage_snapshot(
        &self,
        harness: Harness,
    ) -> Option<std::sync::Arc<LocalUsageSnapshot>> {
        match harness {
            Harness::Codex => self.codex_usage.clone(),
            Harness::Claude => self.claude_usage.clone(),
            Harness::Antigravity => self.antigravity_usage.clone(),
            Harness::Grok => self.grok_usage.clone(),
        }
    }

    pub(crate) fn usage_updated_at(&self, harness: Harness) -> Option<Instant> {
        match harness {
            Harness::Codex => self.codex_usage_updated_at,
            Harness::Claude => self.claude_usage_updated_at,
            Harness::Antigravity => self.antigravity_usage_updated_at,
            Harness::Grok => self.grok_usage_updated_at,
        }
    }

    pub(crate) fn usage_updated_label(&self, harness: crate::harness::Harness) -> Option<String> {
        let updated_at = match harness {
            crate::harness::Harness::Codex => self.codex_usage_updated_at,
            crate::harness::Harness::Claude => self.claude_usage_updated_at,
            crate::harness::Harness::Antigravity => self.antigravity_usage_updated_at,
            crate::harness::Harness::Grok => self.grok_usage_updated_at,
        }?;
        Some(crate::ui::format_updated_label(updated_at))
    }

    pub(crate) fn claude_limits_updated_label(&self) -> Option<String> {
        let updated_at = self.claude_limits_updated_at?;
        Some(crate::ui::format_updated_label(updated_at))
    }

    pub(crate) fn limits_updated_label(&self) -> Option<String> {
        let updated_at = self.limits_updated_at?;
        Some(crate::ui::format_updated_label(updated_at))
    }

    pub(crate) fn account_usage_updated_label(&self) -> Option<String> {
        let updated_at = self.account_usage_updated_at?;
        Some(crate::ui::format_updated_label(updated_at))
    }

    pub(crate) fn limit_reset_button_state(&self) -> LimitResetButtonState {
        if self.limit_reset_in_flight {
            return LimitResetButtonState::InFlight;
        }
        let now = unix_time_seconds();
        if let Some(remaining) = self
            .limit_reset_cooldown_until
            .and_then(|until| until.checked_sub(now))
            .filter(|remaining| *remaining > 0)
        {
            return LimitResetButtonState::Cooldown(remaining as u64);
        }
        if self.limits_enabled && self.limits.as_ref().is_some_and(limit_reset_is_available) {
            LimitResetButtonState::Enabled
        } else {
            LimitResetButtonState::Disabled
        }
    }

    pub(crate) fn limit_reset_disabled_reason(&self) -> &'static str {
        if !self.limits_enabled || self.limits.is_none() {
            "Limits are unavailable."
        } else if self
            .limits
            .as_ref()
            .and_then(|limits| limits.reset_credits_available)
            .unwrap_or(0)
            <= 0
        {
            "No reset credits are available."
        } else {
            "Reset becomes available when a limit reaches 0% remaining."
        }
    }
}

fn limit_reset_is_available(limits: &AccountRateLimits) -> bool {
    limits.reset_credits_available.unwrap_or(0) > 0 && account_has_exhausted_limit(limits)
}

fn account_has_exhausted_limit(limits: &AccountRateLimits) -> bool {
    snapshot_has_exhausted_limit(
        limits.primary.as_ref(),
        limits.secondary.as_ref(),
        limits.individual_limit.as_ref(),
    ) || limits.buckets.iter().any(|bucket| {
        snapshot_has_exhausted_limit(
            bucket.primary.as_ref(),
            bucket.secondary.as_ref(),
            bucket.individual_limit.as_ref(),
        )
    })
}

fn snapshot_has_exhausted_limit(
    primary: Option<&crate::providers::codex::rpc::RateLimitWindow>,
    secondary: Option<&crate::providers::codex::rpc::RateLimitWindow>,
    individual: Option<&crate::providers::codex::rpc::SpendControlLimitSnapshot>,
) -> bool {
    [primary, secondary].into_iter().flatten().any(|window| {
        window
            .used_percent
            .is_some_and(|used| used.is_finite() && used >= 100.0 - LIMIT_EXHAUSTED_EPSILON)
    }) || individual.is_some_and(|limit| {
        limit
            .remaining_percent
            .is_some_and(|remaining| remaining.is_finite() && remaining <= LIMIT_EXHAUSTED_EPSILON)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEMP_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn accent_theme_exposes_requested_normal_and_bright_pairs() {
        let expected = [
            (AccentTheme::Red, Color::Red, Color::LightRed),
            (
                AccentTheme::Orange,
                Color::Rgb(128, 64, 0),
                Color::Rgb(255, 128, 0),
            ),
            (AccentTheme::Yellow, Color::Yellow, Color::LightYellow),
            (
                AccentTheme::Chartreuse,
                Color::Rgb(64, 128, 0),
                Color::Rgb(128, 255, 0),
            ),
            (AccentTheme::Green, Color::Green, Color::LightGreen),
            (
                AccentTheme::SpringGreen,
                Color::Rgb(0, 128, 64),
                Color::Rgb(0, 255, 128),
            ),
            (AccentTheme::Cyan, Color::Cyan, Color::LightCyan),
            (
                AccentTheme::Azure,
                Color::Rgb(0, 64, 128),
                Color::Rgb(0, 128, 255),
            ),
            (AccentTheme::Blue, Color::Blue, Color::LightBlue),
            (
                AccentTheme::Violet,
                Color::Rgb(64, 0, 128),
                Color::Rgb(128, 0, 255),
            ),
            (AccentTheme::Magenta, Color::Magenta, Color::LightMagenta),
            (
                AccentTheme::Rose,
                Color::Rgb(128, 0, 64),
                Color::Rgb(255, 0, 128),
            ),
            (AccentTheme::Gray, Color::Gray, Color::White),
        ];

        assert_eq!(AccentTheme::ALL.len(), expected.len());
        for (index, (theme, accent, accent_bright)) in expected.iter().enumerate() {
            assert_eq!(AccentTheme::ALL[index], *theme);
            assert_eq!(theme.colors(), (*accent, *accent_bright));
            assert_eq!(theme.text_color(), *accent_bright);
            assert_eq!(AccentTheme::from_store(theme.store_value()), Some(*theme));
        }
    }

    #[test]
    fn accent_theme_cycles_through_every_available_theme() {
        let mut theme = AccentTheme::ALL[0];
        for expected in AccentTheme::ALL.iter().copied().skip(1) {
            theme = theme.cycled();
            assert_eq!(theme, expected);
        }
        assert_eq!(theme.cycled(), AccentTheme::ALL[0]);
    }

    #[test]
    fn bar_fill_mode_toggles_between_semigraphic_and_background() {
        assert_eq!(
            BarFillMode::Semigraphic.toggled(),
            BarFillMode::DualColorBackground
        );
        assert_eq!(
            BarFillMode::DualColorBackground.toggled(),
            BarFillMode::Semigraphic
        );
        assert_eq!(
            BarFillMode::from_store(BarFillMode::Semigraphic.store_value()),
            Some(BarFillMode::Semigraphic)
        );
        assert_eq!(
            BarFillMode::from_store(BarFillMode::DualColorBackground.store_value()),
            Some(BarFillMode::DualColorBackground)
        );
    }

    #[test]
    fn ui_hit_targets_include_left_top_and_exclude_right_bottom_edges() {
        let targets = [UiHitTarget {
            area: Rect::new(10, 5, 4, 2),
            action: UiClickAction::SetMetric(UsageMetric::Runs),
        }];

        assert_eq!(
            ui_click_action_at(&targets, 10, 5),
            Some(UiClickAction::SetMetric(UsageMetric::Runs))
        );
        assert_eq!(
            ui_click_action_at(&targets, 13, 6),
            Some(UiClickAction::SetMetric(UsageMetric::Runs))
        );
        assert_eq!(ui_click_action_at(&targets, 14, 5), None);
        assert_eq!(ui_click_action_at(&targets, 10, 7), None);
    }

    #[test]
    fn quit_confirmation_arrows_select_and_enter_uses_the_selected_button() {
        assert_eq!(
            quit_confirmation_command(KeyCode::Left, KeyModifiers::NONE, false),
            Some(QuitConfirmationCommand::SelectYes)
        );
        assert_eq!(
            quit_confirmation_command(KeyCode::Right, KeyModifiers::NONE, true),
            Some(QuitConfirmationCommand::SelectNo)
        );
        assert_eq!(
            quit_confirmation_command(KeyCode::Enter, KeyModifiers::NONE, true),
            Some(QuitConfirmationCommand::Confirm)
        );
        assert_eq!(
            quit_confirmation_command(KeyCode::Enter, KeyModifiers::NONE, false),
            Some(QuitConfirmationCommand::Cancel)
        );
    }

    #[test]
    fn period_scrolling_clamps_at_oldest_and_newest() {
        assert_eq!(scrolled_period_offset(0, 30, 10, 1, true), 1);
        assert_eq!(scrolled_period_offset(19, 30, 10, 5, true), 20);
        assert_eq!(scrolled_period_offset(3, 30, 10, 2, false), 1);
        assert_eq!(scrolled_period_offset(1, 30, 10, 5, false), 0);
        assert_eq!(scrolled_period_offset(4, 5, 10, 1, true), 0);
    }

    #[test]
    fn rapid_scan_catch_up_stops_when_pending_work_cannot_advance() {
        assert!(should_continue_scan_catch_up(4, 10, 1_000, None));
        assert!(should_continue_scan_catch_up(
            3,
            11,
            1_000,
            Some((10, 1_000))
        ));
        assert!(should_continue_scan_catch_up(
            3,
            10,
            1_500,
            Some((10, 1_000))
        ));
        assert!(!should_continue_scan_catch_up(
            1,
            10,
            1_000,
            Some((10, 1_000))
        ));
        assert!(!should_continue_scan_catch_up(0, 10, 1_000, Some((9, 900))));
    }

    fn reset_test_limits(used_percent: Option<f64>, available: i64) -> AccountRateLimits {
        AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: None,
            primary: Some(crate::providers::codex::rpc::RateLimitWindow {
                used_percent,
                window_duration_mins: Some(300.0),
                resets_at: None,
            }),
            secondary: None,
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: Some(available),
            reset_credits: None,
        }
    }

    #[test]
    fn reset_requires_both_a_credit_and_an_exhausted_limit() {
        assert!(limit_reset_is_available(&reset_test_limits(
            Some(99.999),
            1
        )));
        assert!(!limit_reset_is_available(&reset_test_limits(Some(99.0), 1)));
        assert!(!limit_reset_is_available(&reset_test_limits(
            Some(100.0),
            0
        )));
    }

    #[test]
    fn reset_detects_an_exhausted_individual_limit_in_a_bucket() {
        let mut limits = reset_test_limits(Some(20.0), 1);
        limits
            .buckets
            .push(crate::providers::codex::rpc::RateLimitSnapshot {
                limit_id: Some("monthly".to_string()),
                limit_name: None,
                individual_limit: Some(crate::providers::codex::rpc::SpendControlLimitSnapshot {
                    limit: None,
                    remaining_percent: Some(0.0),
                    resets_at: None,
                    used: None,
                }),
                primary: None,
                secondary: None,
                credits: None,
            });
        assert!(limit_reset_is_available(&limits));
    }

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let unique = format!(
            "{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0),
            TEMP_ID_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(format!("llmon-app-{prefix}-{unique}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn screen_cycle_follows_the_tab_order() {
        assert_eq!(
            next_active_screen(ActiveScreen::Usage),
            ActiveScreen::Models
        );
        assert_eq!(next_active_screen(ActiveScreen::Models), ActiveScreen::Cost);
        assert_eq!(
            next_active_screen(ActiveScreen::Cost),
            ActiveScreen::ApiStat
        );
        assert_eq!(
            next_active_screen(ActiveScreen::ApiStat),
            ActiveScreen::Activity
        );
        assert_eq!(
            next_active_screen(ActiveScreen::Activity),
            ActiveScreen::LimitResets
        );
        assert_eq!(
            next_active_screen(ActiveScreen::LimitResets),
            ActiveScreen::Read
        );
        assert_eq!(next_active_screen(ActiveScreen::Read), ActiveScreen::Usage);
    }

    #[test]
    fn load_persisted_ui_state_does_not_restore_last_workspace_without_hint() {
        let llmon_home = make_temp_dir("state-no-hint");
        let mut store = StateStore::default();
        store.global.last_workspace_path = Some("/tmp/old-workspace".to_string());
        write_state_store(&llmon_home, &store).expect("write state store");

        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.workspace_path, None);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn load_persisted_ui_state_uses_workspace_hint_and_workspace_state() {
        let llmon_home = make_temp_dir("state-hint");
        let workspace_path = PathBuf::from("/tmp/repo-workspace");
        let mut store = StateStore::default();
        store.global.last_workspace_path = Some("/tmp/other-workspace".to_string());
        store.workspaces.insert(
            workspace_path.to_string_lossy().into_owned(),
            StoredWorkspaceState {
                no_sessions_confirm_dismissed: true,
                updated_at: 1,
            },
        );
        write_state_store(&llmon_home, &store).expect("write state store");

        let loaded = load_persisted_ui_state(&llmon_home, Some(workspace_path.as_path()))
            .expect("load persisted ui state");
        assert_eq!(loaded.workspace_path, Some(workspace_path));
        assert!(loaded.no_sessions_confirm_dismissed);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn legacy_state_without_display_style_defaults_to_classic() {
        let llmon_home = make_temp_dir("legacy-display-style");
        let store = StateStore::default();
        write_state_store(&llmon_home, &store).expect("write state store");

        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.display_style, DisplayStyle::Classic);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn display_style_round_trips_through_state_store() {
        let llmon_home = make_temp_dir("system-display-style");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.display_style = DisplayStyle::SystemFull;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.display_style, DisplayStyle::SystemFull);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn harness_view_round_trips_through_state_store() {
        let llmon_home = make_temp_dir("harness-view");
        let mut state = PersistedUiState::default_for_workspace(None);
        assert_eq!(state.harness_view, HarnessView::Combined);
        state.harness_view = HarnessView::Claude;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.harness_view, HarnessView::Claude);
        assert_eq!(
            HarnessView::Claude.next(HarnessPage::First),
            HarnessView::Combined
        );
        assert_eq!(
            HarnessView::Combined.next(HarnessPage::First),
            HarnessView::Codex
        );

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn the_all_page_cycles_through_every_harness_and_is_the_default() {
        let all = HarnessPage::All;
        // Combined, then each of the four, and round again.
        let mut view = HarnessView::Combined;
        let mut seen = Vec::new();
        for _ in 0..5 {
            view = view.next(all);
            seen.push(view);
        }
        assert_eq!(
            seen,
            vec![
                HarnessView::Codex,
                HarnessView::Claude,
                HarnessView::Antigravity,
                HarnessView::Grok,
                HarnessView::Combined,
            ]
        );
        // A view of a harness stays itself on the ALL page, and moves to the
        // same position when a page of two is chosen.
        assert_eq!(HarnessView::Grok.on_page(all), HarnessView::Grok);
        assert_eq!(
            HarnessView::Grok.on_page(HarnessPage::First),
            HarnessView::Claude
        );
        assert_eq!(
            HarnessView::Codex.on_page(HarnessPage::Second),
            HarnessView::Antigravity
        );
        assert_eq!(Harness::Antigravity.on_page(all), Harness::Antigravity);
        // F3 goes ALL, 1, 2, and round again; the pages are stored by name.
        assert_eq!(HarnessPage::All.next(), HarnessPage::First);
        assert_eq!(HarnessPage::First.next(), HarnessPage::Second);
        assert_eq!(HarnessPage::Second.next(), HarnessPage::All);
        for page in [HarnessPage::All, HarnessPage::First, HarnessPage::Second] {
            assert_eq!(HarnessPage::from_store(page.store_value()), Some(page));
        }

        // The app starts on the ALL page, and remembers another one.
        let persisted = PersistedUiState::default_for_workspace(None);
        assert_eq!(persisted.harness_page, HarnessPage::All);
        let llmon_home = make_temp_dir("all-page");
        let mut persisted = persisted;
        persisted.harness_page = HarnessPage::Second;
        save_persisted_ui_state(&llmon_home, &persisted).expect("save");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load");
        assert_eq!(loaded.harness_page, HarnessPage::Second);
        let _ = std::fs::remove_dir_all(llmon_home);

        // The selected chart cycles through all four with `x`, and keeps its
        // harness when the ALL page is chosen.
        let mut state = AppState::for_tests();
        state.set_harness_page(all);
        state.usage_focus = Harness::Claude;
        assert!(state.set_harness_page(HarnessPage::Second));
        assert_eq!(state.usage_focus, Harness::Grok);
        assert!(state.set_harness_page(all));
        assert_eq!(state.usage_focus, Harness::Grok);
        assert!(page_has_screen(all, ActiveScreen::ApiStat));
        assert!(!page_has_screen(
            HarnessPage::Second,
            ActiveScreen::LimitResets
        ));
    }

    #[test]
    fn the_second_page_has_its_own_views_and_is_remembered() {
        // The views of a page cycle through its two harnesses.
        let second = HarnessPage::Second;
        assert_eq!(HarnessView::Combined.next(second), HarnessView::Antigravity);
        assert_eq!(HarnessView::Antigravity.next(second), HarnessView::Grok);
        assert_eq!(HarnessView::Grok.next(second), HarnessView::Combined);

        // Another page keeps the position: the right harness stays right.
        assert_eq!(HarnessView::Claude.on_page(second), HarnessView::Grok);
        assert_eq!(
            HarnessView::Antigravity.on_page(HarnessPage::First),
            HarnessView::Codex
        );
        assert_eq!(HarnessView::Combined.on_page(second), HarnessView::Combined);
        assert_eq!(HarnessView::Grok.on_page(second), HarnessView::Grok);

        let mut state = AppState::for_tests();
        state.harness_view = HarnessView::Claude;
        state.usage_focus = Harness::Claude;
        assert!(state.set_harness_page(second));
        assert_eq!(state.harness_view, HarnessView::Grok);
        assert_eq!(state.usage_focus, Harness::Grok);
        assert!(!state.set_harness_page(second), "already there");
        assert!(state.set_harness_page(HarnessPage::First));
        assert_eq!(state.harness_view, HarnessView::Claude);
        assert_eq!(state.usage_focus, Harness::Claude);

        // The page and its view survive a restart; a view saved for the other
        // page is moved to this one.
        let llmon_home = make_temp_dir("harness-page");
        let mut persisted = PersistedUiState::default_for_workspace(None);
        persisted.harness_page = second;
        persisted.harness_view = HarnessView::Antigravity;
        save_persisted_ui_state(&llmon_home, &persisted).expect("save");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load");
        assert_eq!(loaded.harness_page, second);
        assert_eq!(loaded.harness_view, HarnessView::Antigravity);
        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn theme_settings_round_trip_through_state_store() {
        let llmon_home = make_temp_dir("theme-settings");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.harness_themes = HarnessThemes {
            codex: AccentTheme::Magenta,
            claude: AccentTheme::Blue,
            antigravity: AccentTheme::Rose,
            grok: AccentTheme::Yellow,
        };
        state.usage_focus = Harness::Claude;
        state.bar_fill_mode = BarFillMode::DualColorBackground;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.harness_themes, state.harness_themes);
        assert_eq!(loaded.usage_focus, Harness::Claude);
        assert_eq!(loaded.bar_fill_mode, BarFillMode::DualColorBackground);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn active_reset_cooldown_round_trips_through_state_store() {
        let llmon_home = make_temp_dir("limit-reset-cooldown");
        let mut state = PersistedUiState::default_for_workspace(None);
        let cooldown_until = unix_time_seconds().saturating_add(3_600);
        state.limit_reset_cooldown_until = Some(cooldown_until);

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.limit_reset_cooldown_until, Some(cooldown_until));

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn legacy_state_without_theme_settings_uses_defaults() {
        let llmon_home = make_temp_dir("legacy-theme-settings");
        let path = llmon_home.join(STATE_STORE_FILE_NAME);
        let legacy = serde_json::json!({
            "schema_version": 2,
            "global": {
                "display_style": "system-full",
                "updated_at": 1
            },
            "workspaces": {}
        });
        crate::storage::write_private_file(
            &path,
            &serde_json::to_vec_pretty(&legacy).expect("encode legacy state"),
        )
        .expect("write legacy state");

        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load legacy ui state");
        assert_eq!(loaded.display_style, DisplayStyle::SystemFull);
        assert_eq!(loaded.harness_themes, HarnessThemes::default());
        assert_eq!(loaded.usage_focus, Harness::Codex);
        assert_eq!(loaded.bar_fill_mode, BarFillMode::Semigraphic);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn single_accent_theme_of_earlier_state_becomes_the_codex_theme() {
        let llmon_home = make_temp_dir("legacy-accent-theme");
        let path = llmon_home.join(STATE_STORE_FILE_NAME);
        let legacy = serde_json::json!({
            "schema_version": 2,
            "global": {"accent_theme": "violet", "updated_at": 1},
            "workspaces": {}
        });
        crate::storage::write_private_file(
            &path,
            &serde_json::to_vec_pretty(&legacy).expect("encode legacy state"),
        )
        .expect("write legacy state");

        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load legacy ui state");
        assert_eq!(loaded.harness_themes.codex, AccentTheme::Violet);
        assert_eq!(
            loaded.harness_themes.claude,
            HarnessThemes::default().claude
        );

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn cost_project_selection_moves_within_the_list() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Cost;
        state.cost_project_count = 5;
        assert!(move_cost_project_selection(&mut state, 1));
        assert_eq!(state.cost_projects.selected(), Some(1));
        assert!(move_cost_project_selection(&mut state, isize::MAX));
        assert_eq!(state.cost_projects.selected(), Some(4));
        assert!(!move_cost_project_selection(&mut state, 10), "already last");
        assert!(move_cost_project_selection(&mut state, isize::MIN));
        assert_eq!(state.cost_projects.selected(), Some(0));
        state.active_screen = ActiveScreen::Models;
        assert!(!move_cost_project_selection(&mut state, 1));
    }

    #[test]
    fn sync_publish_waits_for_every_harness_then_throttles() {
        let (tx, mut rx) = watch::channel(None);
        let settings = crate::sync::SyncSettings {
            dir: PathBuf::from("/share"),
            machine: crate::sync::MachineInfo {
                id: "0123456789abcdef".to_string(),
                name: "pc-a".to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.3".to_string(),
                utc_offset_minutes: 0,
            },
            share_titles: false,
            ignore: Vec::new(),
            key: None,
        };
        let mut state = AppState::for_tests();
        state.sync = Some(SyncState::new(settings, tx, 2));
        let export = std::sync::Arc::new(crate::usage::UsageExport::default());
        let note = |state: &mut AppState, harness| {
            state
                .sync
                .as_mut()
                .expect("sync")
                .note_usage(harness, Some(export.clone()));
        };

        note(&mut state, Harness::Codex);
        queue_sync_publish(&mut state);
        assert!(rx.borrow().is_none(), "the first file waits for Claude");

        note(&mut state, Harness::Claude);
        queue_sync_publish(&mut state);
        let first = rx.borrow_and_update().clone().expect("queued");
        assert_eq!(first.usage.len(), 2);

        // New usage inside the minimum interval is held back.
        note(&mut state, Harness::Codex);
        queue_sync_publish(&mut state);
        assert!(!rx.has_changed().expect("open"), "throttled");
        assert!(state.sync.as_ref().expect("sync").dirty, "still pending");

        // Without opt-in nothing is ever queued.
        let mut off = AppState::for_tests();
        assert!(off.sync.is_none());
        queue_sync_publish(&mut off);
    }

    #[test]
    fn machine_scope_key_needs_distributed_mode_and_is_remembered() {
        let (usage_tx, _usage_rx) = mpsc::channel::<()>(1);
        let (limits_tx, _limits_rx) = mpsc::channel::<()>(1);
        let (reset_tx, _reset_rx) = mpsc::channel::<String>(1);
        let (catalog_tx, _catalog_rx) = mpsc::channel::<()>(1);
        let home = make_temp_dir("machine-scope");
        let press = |state: &mut AppState| {
            handle_input_event(
                state,
                Event::Key(crossterm::event::KeyEvent::new(
                    KeyCode::Char('m'),
                    KeyModifiers::NONE,
                )),
                &usage_tx,
                &limits_tx,
                &reset_tx,
                &catalog_tx,
                &home,
            )
            .expect("handle key")
        };

        let mut state = AppState::for_tests();
        assert_eq!(state.machine_scope, MachineScope::All);
        let _ = press(&mut state);
        assert_eq!(state.machine_scope, MachineScope::All, "off without opt-in");

        let (tx, _rx) = watch::channel(None);
        let settings = crate::sync::SyncSettings {
            dir: PathBuf::from("/share"),
            machine: crate::sync::MachineInfo {
                id: "0123456789abcdef".to_string(),
                name: "pc-a".to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.4".to_string(),
                utc_offset_minutes: 0,
            },
            share_titles: false,
            ignore: Vec::new(),
            key: None,
        };
        state.sync = Some(SyncState::new(settings, tx, 1));
        let _ = press(&mut state);
        assert_eq!(state.machine_scope, MachineScope::ThisPc);
        assert!(apply_ui_click_action(
            &mut state,
            UiClickAction::SetMachineScope(MachineScope::All)
        ));
        assert_eq!(state.machine_scope, MachineScope::All);

        // The choice survives a restart.
        let mut persisted = PersistedUiState::from_app_state(&state);
        persisted.machine_scope = MachineScope::ThisPc;
        save_persisted_ui_state(&home, &persisted).expect("save");
        let loaded = load_persisted_ui_state(&home, None).expect("load");
        assert_eq!(loaded.machine_scope, MachineScope::ThisPc);
        let _ = std::fs::remove_dir_all(home);
    }

    fn test_sync_state() -> SyncState {
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let settings = crate::sync::SyncSettings {
            dir: std::path::PathBuf::from("/share"),
            machine: crate::sync::MachineInfo {
                id: "00000000000000000000000000000000".to_string(),
                name: "this-pc".to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.14".to_string(),
                utc_offset_minutes: 0,
            },
            share_titles: false,
            ignore: Vec::new(),
            key: None,
        };
        SyncState::new(settings, tx, 1)
    }

    /// A machine's file with one Codex session.
    fn peer_with_session(
        name: &str,
        id: &str,
        session_id: &str,
    ) -> std::sync::Arc<crate::sync::SyncFile> {
        let session = crate::sync::ExportSession {
            id: session_id.to_string(),
            cwd: "/peer/project".to_string(),
            started_at: Some("2026-09-01T10:00:00Z".to_string()),
            started_ms: 1_788_000_000_000,
            model: None,
            provider: None,
            client_version: None,
            branch: None,
            commit: None,
            repo: None,
            title: None,
            subagents: 0,
            tokens: Some(10),
        };
        std::sync::Arc::new(crate::sync::SyncFile {
            format: crate::sync::SYNC_FORMAT.to_string(),
            version: crate::sync::SYNC_VERSION,
            machine: crate::sync::MachineInfo {
                id: id.to_string(),
                name: name.to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.14".to_string(),
                utc_offset_minutes: 0,
            },
            generated_at: 1,
            usage: BTreeMap::new(),
            sessions: BTreeMap::from([("codex".to_string(), vec![session])]),
        })
    }

    #[test]
    fn history_follows_the_machine_scope_and_a_gone_machine_is_deselected() {
        use crate::sync::{PeerKey, PeerScan};
        const ID_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const ID_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let mut state = AppState::for_tests();
        state.sync = Some(test_sync_state());
        let (key_a, key_b) = (PeerKey::of(ID_A), PeerKey::of(ID_B));

        // A choice kept from the last run waits for the first read.
        state.machine_scope = MachineScope::Peer(key_b);
        assert!(handle_app_event(
            &mut state,
            AppEvent::PeersUpdated(Err(anyhow::anyhow!("folder not mounted")))
        ));
        assert_eq!(state.machine_scope, MachineScope::Peer(key_b));

        let scan = PeerScan {
            peers: vec![
                peer_with_session("pc-a", ID_A, "session-a"),
                peer_with_session("pc-b", ID_B, "session-b"),
            ],
            problems: Vec::new(),
        };
        handle_app_event(&mut state, AppEvent::PeersUpdated(Ok(scan)));
        assert_eq!(
            state.machine_scope,
            MachineScope::Peer(key_b),
            "still there"
        );

        let sync = state.sync.as_ref().expect("sync");
        let titles = |sessions: &[crate::read::scan::SessionSummary]| -> Vec<String> {
            let mut ids: Vec<String> = sessions.iter().map(|s| s.session_id.clone()).collect();
            ids.sort();
            ids
        };
        let (all, show, hide_local) = sync.history_view(MachineScope::All);
        assert_eq!(
            (titles(&all), show, hide_local),
            (vec!["session-a".into(), "session-b".into()], true, false)
        );
        let (_, show, hide_local) = sync.history_view(MachineScope::ThisPc);
        assert_eq!((show, hide_local), (false, false));
        let (only_b, show, hide_local) = sync.history_view(MachineScope::Peer(key_b));
        assert_eq!(
            (titles(&only_b), show, hide_local),
            (vec!["session-b".into()], true, true)
        );
        let (only_a, _, _) = sync.history_view(MachineScope::Peer(key_a));
        assert_eq!(titles(&only_a), vec!["session-a".to_string()]);
        let (unknown, show, hide_local) = sync.history_view(MachineScope::Peer(PeerKey::of(
            "cccccccccccccccccccccccccccccccc",
        )));
        assert_eq!((unknown.len(), show, hide_local), (0, true, true));

        // pc-b's file disappears from the folder: its scope is dropped.
        let scan = PeerScan {
            peers: vec![peer_with_session("pc-a", ID_A, "session-a")],
            problems: Vec::new(),
        };
        handle_app_event(&mut state, AppEvent::PeersUpdated(Ok(scan)));
        assert_eq!(state.machine_scope, MachineScope::All);
        let (only_b, _, _) = state
            .sync
            .as_ref()
            .expect("sync")
            .history_view(MachineScope::Peer(key_b));
        assert!(only_b.is_empty());
    }

    #[test]
    fn machine_scopes_are_stored_as_text() {
        use crate::sync::PeerKey;
        let key = PeerKey::of("0123456789abcdef0123456789abcdef");
        for scope in [
            MachineScope::All,
            MachineScope::ThisPc,
            MachineScope::Peer(key),
        ] {
            assert_eq!(MachineScope::from_store(&scope.store_value()), Some(scope));
        }
        assert_eq!(
            MachineScope::Peer(key).store_value(),
            "peer:0123456789abcdef"
        );
        for bad in [
            "",
            "peers",
            "peer:",
            "peer:123",
            "peer:zzzzzzzzzzzzzzzz",
            "peer:0123456789abcdef0",
        ] {
            assert_eq!(MachineScope::from_store(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_top_models_range_cycles_with_d_and_is_remembered() {
        let (usage_tx, _usage_rx) = mpsc::channel::<()>(1);
        let (limits_tx, _limits_rx) = mpsc::channel::<()>(1);
        let (reset_tx, _reset_rx) = mpsc::channel::<String>(1);
        let (catalog_tx, _catalog_rx) = mpsc::channel::<()>(1);
        let home = make_temp_dir("top-models-range");
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        assert_eq!(state.top_models_range, DayRange::Last30Days, "as it was");

        let press_d = |state: &mut AppState| {
            handle_input_event(
                state,
                Event::Key(crossterm::event::KeyEvent::new(
                    KeyCode::Char('d'),
                    KeyModifiers::NONE,
                )),
                &usage_tx,
                &limits_tx,
                &reset_tx,
                &catalog_tx,
                &home,
            )
            .expect("handle key");
            state.top_models_range
        };
        let seen: Vec<DayRange> = (0..5).map(|_| press_d(&mut state)).collect();
        assert_eq!(
            seen,
            vec![
                DayRange::AllTime,
                DayRange::Today,
                DayRange::Last7Days,
                DayRange::Last30Days,
                DayRange::AllTime
            ]
        );
        assert_eq!(
            state.models_range,
            DayRange::Last30Days,
            "MODELS is separate"
        );

        assert!(apply_ui_click_action(
            &mut state,
            UiClickAction::SetTopModelsRange(DayRange::Today)
        ));
        assert!(!apply_ui_click_action(
            &mut state,
            UiClickAction::SetTopModelsRange(DayRange::Today)
        ));

        // The choice survives a restart; MODELS and COST never take today.
        let persisted = PersistedUiState::from_app_state(&state);
        save_persisted_ui_state(&home, &persisted).expect("save");
        let loaded = load_persisted_ui_state(&home, None).expect("load");
        assert_eq!(loaded.top_models_range, DayRange::Today);
        assert_eq!(DayRange::from_store("today"), None);
        assert_eq!(DayRange::Today.cycled(), DayRange::Last7Days);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn color_theme_control_edits_the_focused_harness() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.harness_view = HarnessView::Combined;
        assert_eq!(state.focused_harness(), Harness::Codex);

        assert!(apply_ui_click_action(
            &mut state,
            UiClickAction::SetUsageFocus(Harness::Claude)
        ));
        assert!(apply_ui_click_action(
            &mut state,
            UiClickAction::SetAccentTheme(AccentTheme::Green)
        ));
        assert_eq!(state.harness_themes.claude, AccentTheme::Green);
        assert_eq!(state.harness_themes.codex, HarnessThemes::default().codex);
        assert_eq!(state.accent_colors(), AccentTheme::Green.colors());

        // A single view focuses its own harness; other screens show Codex.
        state.harness_view = HarnessView::Codex;
        assert_eq!(state.focused_harness(), Harness::Codex);
        state.harness_view = HarnessView::Claude;
        state.active_screen = ActiveScreen::Activity;
        assert_eq!(state.focused_harness(), Harness::Claude);
        state.active_screen = ActiveScreen::ApiStat;
        assert_eq!(state.focused_harness(), Harness::Codex);
    }

    #[test]
    fn api_stat_controls_round_trip_through_state_store() {
        let llmon_home = make_temp_dir("api-stat-controls");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.api_stat_grouping = ApiStatGrouping::Month;
        state.api_stat_graph = ApiStatGraph::Heat;
        state.api_stat_orientation = ChartOrientation::Horizontal;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.api_stat_grouping, ApiStatGrouping::Month);
        assert_eq!(loaded.api_stat_graph, ApiStatGraph::Heat);
        assert_eq!(loaded.api_stat_orientation, ChartOrientation::Horizontal);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn usage_grouping_and_zone_round_trip_through_state_store() {
        let llmon_home = make_temp_dir("usage-zone-controls");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.range = ChartRange::Month;
        state.usage_zone = UsageZone::Utc;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.range, ChartRange::Month);
        assert_eq!(loaded.usage_zone, UsageZone::Utc);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn quit_confirmation_preference_round_trips_through_state_store() {
        let llmon_home = make_temp_dir("quit-confirmation-preference");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.skip_quit_confirmation = true;

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert!(loaded.skip_quit_confirmation);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn history_project_controls_round_trip_through_state_store() {
        let llmon_home = make_temp_dir("history-project-controls");
        let mut state = PersistedUiState::default_for_workspace(None);
        state.history_project_view_mode = crate::read::catalog::ProjectViewMode::Custom;
        state.history_deep_depth = 5;
        state
            .history_selected_projects
            .insert("remote:example.com/team/project".to_string());
        state
            .history_explicitly_excluded_projects
            .insert("path:/home/example/hidden".to_string());

        save_persisted_ui_state(&llmon_home, &state).expect("save persisted ui state");
        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(
            loaded.history_project_view_mode,
            crate::read::catalog::ProjectViewMode::Custom
        );
        assert_eq!(loaded.history_deep_depth, 5);
        assert_eq!(
            loaded.history_selected_projects,
            state.history_selected_projects
        );
        assert_eq!(
            loaded.history_explicitly_excluded_projects,
            state.history_explicitly_excluded_projects
        );

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn state_schema_one_migrates_by_applying_catalog_defaults() {
        let llmon_home = make_temp_dir("state-schema-one");
        let mut store = StateStore {
            schema_version: 1,
            ..StateStore::default()
        };
        store.global.display_style = Some(DisplayStyle::SystemFull.store_value().to_string());
        write_state_store(&llmon_home, &store).expect("write legacy state");

        let loaded = load_persisted_ui_state_with_history_depth(&llmon_home, None, 4)
            .expect("load legacy state");
        assert_eq!(loaded.display_style, DisplayStyle::SystemFull);
        assert_eq!(
            loaded.history_project_view_mode,
            crate::read::catalog::ProjectViewMode::Strict
        );
        assert_eq!(loaded.history_deep_depth, 4);

        let _ = std::fs::remove_dir_all(llmon_home);
    }

    #[test]
    fn legacy_system_style_restores_as_system_compact() {
        let llmon_home = make_temp_dir("legacy-system-display-style");
        let mut store = StateStore::default();
        store.global.display_style = Some("system".to_string());
        write_state_store(&llmon_home, &store).expect("write state store");

        let loaded = load_persisted_ui_state(&llmon_home, None).expect("load persisted ui state");
        assert_eq!(loaded.display_style, DisplayStyle::SystemCompact);

        let _ = std::fs::remove_dir_all(llmon_home);
    }
}
