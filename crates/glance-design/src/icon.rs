//! Semantic icon identifiers mapped once to SF Symbol names.

/// Semantic icons used by the shared native UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconId {
    Settings,
    Display,
    Moon,
    Motion,
    Media,
    Calendar,
    Shelf,
    Privacy,
    Search,
    ChevronDown,
    ChevronRight,
    Check,
    Close,
    Plus,
    Trash,
    Share,
    AirDrop,
    Preview,
}

impl IconId {
    pub const ALL: [IconId; 18] = [
        Self::Settings,
        Self::Display,
        Self::Moon,
        Self::Motion,
        Self::Media,
        Self::Calendar,
        Self::Shelf,
        Self::Privacy,
        Self::Search,
        Self::ChevronDown,
        Self::ChevronRight,
        Self::Check,
        Self::Close,
        Self::Plus,
        Self::Trash,
        Self::Share,
        Self::AirDrop,
        Self::Preview,
    ];

    /// The single SF Symbol name for this semantic icon.
    pub const fn sf_symbol(self) -> &'static str {
        match self {
            Self::Settings => "gearshape",
            Self::Display => "display",
            Self::Moon => "moon",
            Self::Motion => "wind",
            Self::Media => "music.note",
            Self::Calendar => "calendar",
            Self::Shelf => "tray.full",
            Self::Privacy => "hand.raised",
            Self::Search => "magnifyingglass",
            Self::ChevronDown => "chevron.down",
            Self::ChevronRight => "chevron.right",
            Self::Check => "checkmark",
            Self::Close => "xmark",
            Self::Plus => "plus",
            Self::Trash => "trash",
            Self::Share => "square.and.arrow.up",
            Self::AirDrop => "airplayaudio",
            Self::Preview => "eye",
        }
    }
}
