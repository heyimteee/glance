#![forbid(unsafe_code)]

/// Converts a pure `glance-core` motion spring into the Rune renderer's spring type.
pub fn to_rune_spring(spring: glance_core::motion::Spring) -> rune::Spring {
    rune::Spring::new(spring.duration, spring.bounce)
}

pub mod battery;
pub mod calendar_strip;
pub mod contrast;
pub mod hotkey;
pub mod icons;
pub mod music;
pub mod notch_shell;
pub mod shelf;
pub mod theme;
