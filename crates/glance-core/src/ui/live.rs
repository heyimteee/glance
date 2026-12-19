//! Live-binding keys and values for high-frequency leaves (media time, synth bars, progress).

use std::fmt;

/// Stable key of a value that updates faster than the view revision (for example 1 Hz media
/// time or 30 Hz synth bars). It is valid only on a value-bearing leaf.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LiveBindingKey(String);

impl LiveBindingKey {
    /// Creates a non-empty live-binding key.
    pub fn new(key: impl Into<String>) -> Self {
        let key = key.into();
        assert!(!key.is_empty(), "LiveBindingKey must not be empty");
        Self(key)
    }

    /// The key text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for LiveBindingKey {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for LiveBindingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for LiveBindingKey {
    fn from(key: &str) -> Self {
        Self::new(key)
    }
}

impl From<String> for LiveBindingKey {
    fn from(key: String) -> Self {
        Self::new(key)
    }
}

/// Current value of a live binding. Consumers apply these directly to backend handles without
/// rebuilding the view or re-laying out the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveValue {
    /// Text readout (media elapsed time, song title, etc.).
    Text(String),
    /// Progress fraction in `0.0..=1.0`.
    Progress(f32),
    /// Three synthesized spectrum bar magnitudes.
    SynthBars([f32; 3]),
}

impl LiveValue {
    /// Whether every numeric component is finite.
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Text(_) => true,
            Self::Progress(value) => value.is_finite(),
            Self::SynthBars(bars) => bars.iter().all(|bar| bar.is_finite()),
        }
    }

    /// Short text representation used for accessibility values.
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Progress(value) => format!("{:.0}%", value * 100.0),
            Self::SynthBars(bars) => format!("{:.2}, {:.2}, {:.2}", bars[0], bars[1], bars[2]),
        }
    }
}
