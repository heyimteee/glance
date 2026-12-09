//! One owned, generation-fenced build of a Settings page.
//!
//! A page built after the window is shown is realised in three bounded phases: construct,
//! layout and raster. The layout phase takes two owned turns (install, then lay out) for pages
//! whose combined attach + subtree solve exceeds the 8 ms interaction budget (Media and Memory).
//! This value owns the pane, the window's build generation and the phase; the macOS window owns
//! the AppKit views that go with it.
//!
//! The value is pure so the rule is testable on Linux: a turn is dropped when the window is
//! closing or its generation changed, and the attach path can finish every phase still owed
//! synchronously. It is the same state machine in every tier; no step is shared between panes.

/// The three bounded turns of one post-show page build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageBuildPhase {
    /// Create the page view and its scroll shell, add it below the active page and apply the
    /// pane rectangle. The page is not laid out yet.
    Construct,
    /// Install the scroll and lay the page out at the pane width. Media and Memory run this
    /// phase in two turns (install, then layout) so neither turn crosses the 8 ms budget;
    /// General uses one turn.
    Layout,
    /// Rasterise the page's visible rect once so the first unhide is a visibility toggle.
    Raster,
}

impl PageBuildPhase {
    /// Stable label for the gate's stage list and the diagnostic log.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Construct => "pane_build",
            Self::Layout => "pane_layout",
            Self::Raster => "pane_raster",
        }
    }

    const fn next(self) -> Option<Self> {
        match self {
            Self::Construct => Some(Self::Layout),
            Self::Layout => Some(Self::Raster),
            Self::Raster => None,
        }
    }
}

/// What the current turn may do with this build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageBuildTurn {
    /// Run this phase, then call [`PageBuild::finished`].
    Work(PageBuildPhase),
    /// Every phase is done; the caller may commit the views into the window.
    Commit,
    /// The generation is stale or the window is closing: touch nothing and drop the build.
    Drop,
}

/// One post-show page build. Cheap to store; the AppKit views live beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageBuild {
    pane: usize,
    generation: u64,
    phase: PageBuildPhase,
    done: bool,
}

impl PageBuild {
    /// Starts a build for `pane` in the window generation captured when the build began.
    pub const fn new(pane: usize, generation: u64) -> Self {
        Self {
            pane,
            generation,
            phase: PageBuildPhase::Construct,
            done: false,
        }
    }

    pub const fn pane(&self) -> usize {
        self.pane
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub const fn phase(&self) -> PageBuildPhase {
        self.phase
    }

    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Whether this pane splits `Layout` into two bounded turns: subview install + pane frame,
    /// followed by the AppKit subtree layout pass.
    pub const fn splits_layout(&self) -> bool {
        matches!(self.pane, 1 | 2)
    }

    /// Claims the next turn. `closing` is the live window's close state; `generation` is its
    /// current build generation. A stale or closing build is dropped before it can touch a view.
    pub fn claim(&mut self, generation: u64, closing: bool) -> PageBuildTurn {
        if closing || generation != self.generation {
            return PageBuildTurn::Drop;
        }
        if self.done {
            PageBuildTurn::Commit
        } else {
            PageBuildTurn::Work(self.phase)
        }
    }

    /// Records that the claimed phase completed. Returns false and does not advance when the
    /// phase does not match or the build is already done.
    pub fn finished(&mut self, phase: PageBuildPhase) -> bool {
        if self.done || phase != self.phase {
            return false;
        }
        match phase.next() {
            Some(next) => self.phase = next,
            None => self.done = true,
        }
        true
    }

    /// Every phase still owed, starting with the current one. Empty when done.
    pub fn remaining(&self) -> Vec<PageBuildPhase> {
        if self.done {
            return Vec::new();
        }
        let mut phases = vec![self.phase];
        let mut phase = self.phase;
        while let Some(next) = phase.next() {
            phases.push(next);
            phase = next;
        }
        phases
    }

    /// Finishes every phase still owed at once. This is the attach path: a user who selects a
    /// page mid-build must never see an incomplete page.
    pub fn finish(&mut self) -> Vec<PageBuildPhase> {
        let phases = self.remaining();
        self.done = true;
        phases
    }
}
