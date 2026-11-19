//! A committed outcome the program already decided. Painters may dress it; they may not change it.

/// Locked beat lines plus a plain fallback when painting is unavailable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommittedBeat {
    /// Facts the program committed this turn (shown or painted verbatim in meaning).
    pub locked_outcome: Vec<String>,
    /// Plain line if painting fails — must match `locked_outcome`, never replace it.
    pub fallback: String,
    /// Header lines (✅ Success / ❌ Failure, scene tags) shown with the beat.
    pub banners: Vec<String>,
}

impl CommittedBeat {
    pub fn new(locked_outcome: Vec<String>, fallback: impl Into<String>) -> Self {
        Self {
            locked_outcome,
            fallback: fallback.into(),
            banners: Vec::new(),
        }
    }

    pub fn with_banner(mut self, banner: impl Into<String>) -> Self {
        self.banners.push(banner.into());
        self
    }
}
