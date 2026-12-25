/// A coding-agent CLI whose local logs and limits llmon reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Harness {
    Codex,
    Claude,
    Antigravity,
    Grok,
}

impl Harness {
    /// Stable identifier used in the scan cache and config. Never change an
    /// existing value: cache rows and settings are keyed by it.
    pub fn key(self) -> &'static str {
        match self {
            Harness::Codex => "codex",
            Harness::Claude => "claude",
            Harness::Antigravity => "antigravity",
            Harness::Grok => "grok",
        }
    }

    /// The name on a tag next to a project or a session.
    pub fn tag(self) -> &'static str {
        match self {
            Harness::Codex => "CODEX",
            Harness::Claude => "CLAUDE",
            Harness::Antigravity => "AGY",
            Harness::Grok => "GROK",
        }
    }

    /// Two letters, for a list too narrow for `tag`.
    pub fn short_tag(self) -> &'static str {
        match self {
            Harness::Codex => "CX",
            Harness::Claude => "CL",
            Harness::Antigravity => "AG",
            Harness::Grok => "GK",
        }
    }

    /// Position in `ALL_HARNESSES`.
    pub fn index(self) -> usize {
        match self {
            Harness::Codex => 0,
            Harness::Claude => 1,
            Harness::Antigravity => 2,
            Harness::Grok => 3,
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        ALL_HARNESSES
            .into_iter()
            .find(|harness| harness.key() == key)
    }

    /// This harness alone as a slice, for iteration.
    pub fn only(self) -> &'static [Harness] {
        match self {
            Harness::Codex => &[Harness::Codex],
            Harness::Claude => &[Harness::Claude],
            Harness::Antigravity => &[Harness::Antigravity],
            Harness::Grok => &[Harness::Grok],
        }
    }

    /// This harness on `page`: itself when the page has it, else the one in
    /// the same position of the pair (Codex and Antigravity, Claude and Grok).
    pub fn on_page(self, page: HarnessPage) -> Harness {
        if page.contains(self) {
            return self;
        }
        let position = self
            .page()
            .slice()
            .iter()
            .position(|harness| *harness == self)
            .unwrap_or(0);
        let slice = page.slice();
        slice[position.min(slice.len() - 1)]
    }

    /// The page of two this harness is on.
    pub fn page(self) -> HarnessPage {
        match self {
            Harness::Codex | Harness::Claude => HarnessPage::First,
            Harness::Antigravity | Harness::Grok => HarnessPage::Second,
        }
    }
}

pub const ALL_HARNESSES: [Harness; 4] = [
    Harness::Codex,
    Harness::Claude,
    Harness::Antigravity,
    Harness::Grok,
];

/// What the screens show. A page of two harnesses puts them side by side in
/// its combined view (page 1 Codex and Claude, page 2 Antigravity and Grok);
/// `All` is the main page, with all four in a 2 x 2 combined view (Codex and
/// Claude on the left, Antigravity and Grok on the right).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum HarnessPage {
    #[default]
    All,
    First,
    Second,
}

impl HarnessPage {
    /// The harnesses of the page, in display order: the left and right one of
    /// a pair, or all four.
    pub fn slice(self) -> &'static [Harness] {
        match self {
            HarnessPage::All => &ALL_HARNESSES,
            HarnessPage::First => &[Harness::Codex, Harness::Claude],
            HarnessPage::Second => &[Harness::Antigravity, Harness::Grok],
        }
    }

    pub fn contains(self, harness: Harness) -> bool {
        self.slice().contains(&harness)
    }

    /// The pair of a page of two: left and right in its combined view. `All`
    /// has no pair; its first two are returned.
    pub fn harnesses(self) -> [Harness; 2] {
        let slice = self.slice();
        [slice[0], slice[1]]
    }

    /// The other page of two (for the harness in the same position on it).
    pub fn other(self) -> Self {
        match self {
            HarnessPage::First => HarnessPage::Second,
            HarnessPage::Second => HarnessPage::First,
            HarnessPage::All => HarnessPage::All,
        }
    }

    /// The page after this one (F3): ALL, 1, 2, and round again.
    pub fn next(self) -> Self {
        match self {
            HarnessPage::All => HarnessPage::First,
            HarnessPage::First => HarnessPage::Second,
            HarnessPage::Second => HarnessPage::All,
        }
    }

    /// What the page pill says.
    pub fn label(self) -> &'static str {
        match self {
            HarnessPage::All => "ALL",
            HarnessPage::First => "1",
            HarnessPage::Second => "2",
        }
    }

    pub fn store_value(self) -> &'static str {
        match self {
            HarnessPage::All => "all",
            HarnessPage::First => "1",
            HarnessPage::Second => "2",
        }
    }

    pub fn from_store(value: &str) -> Option<Self> {
        match value {
            "all" => Some(HarnessPage::All),
            "1" => Some(HarnessPage::First),
            "2" => Some(HarnessPage::Second),
            _ => None,
        }
    }
}
