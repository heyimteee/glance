//! Zero-blur declarative Music live activity pill and expanded Home player.
//!
//! GPU & memory invariants:
//! - Reuses ONE single [`rune::Pixels`] slot shared across compact mini artwork (`22×22 pt`)
//!   and expanded album cover (`48×48 pt`), trimmed back to a 4-byte `1×1` texture on Deep Dormant.
//! - Uses single-pass `.radial_gradient(...)` for OKLCH ambient cover-art glow (zero offscreen
//!   `Rgba16Float` blur layers, zero `.clip_rounded()` containers).
//! - Drives both the 4-bar compact audio spectrum and the interactive expanded seek scrubber
//!   purely through [`rune::Live`] / [`rune::LiveText`] uniforms (`tx.live_only()`) with ZERO
//!   view rebuilds and ZERO timers when playback is paused or dormant.

use glance_core::media::{
    MediaCommand, MediaTrack, OklchAccent, PlaybackState, RepeatMode, format_media_time,
    progress_fraction,
};
use glance_core::platform::PlatformEvent;
use rune::{
    Color, Cursor, Drag, El, Live, LiveText, Phase, Pixels, RadialRadius, SurfaceFit, TextStyle,
    Tx, col, el, icon, memo, row, spacer, text,
};

use crate::icons;
use crate::notch_shell::NotchShellState;

pub const KEY_COMPACT_ART: &str = "music-compact-art";
pub const KEY_COMPACT_SPECTRUM: &str = "music-compact-spectrum";
pub const KEY_MUSIC_CARD: &str = "slot-media";
pub const KEY_EXPANDED_ART: &str = "music-expanded-art";
pub const KEY_MUSIC_SEEK_BAR: &str = "music-seek-bar";
pub const KEY_MUSIC_SEEK_FILL: &str = "music-seek-fill";
pub const KEY_MUSIC_SEEK_THUMB: &str = "music-seek-thumb";
pub const KEY_MUSIC_BTN_SHUFFLE: &str = "music-btn-shuffle";
pub const KEY_MUSIC_BTN_PREV: &str = "music-btn-prev";
pub const KEY_MUSIC_BTN_PLAY_PAUSE: &str = "music-btn-play-pause";
pub const KEY_MUSIC_BTN_NEXT: &str = "music-btn-next";
pub const KEY_MUSIC_BTN_REPEAT: &str = "music-btn-repeat";

/// Exact compact 4-bar spectrum geometry (`16×14 pt` box, four `2.5 pt` rounded bars).
const SPECTRUM_HEIGHT: f32 = 14.0;
const SPECTRUM_BAR_WIDTH: f32 = 2.5;
const SPECTRUM_BAR_STRIDE: f32 = 4.5;
const SPECTRUM_PAUSED_HEIGHTS: [f32; 4] = [4.0, 5.5, 4.5, 3.5];

/// Seek track dimensions inside the expanded Home card (`277 pt` card - `24 pt` px - `64 pt` labels/gaps).
pub const SEEK_TRACK_WIDTH: f32 = 188.0;
const SEEK_HIT_HEIGHT: f32 = 14.0;
const SEEK_TRACK_HEIGHT: f32 = 3.5;
const SEEK_TRACK_TOP: f32 = (SEEK_HIT_HEIGHT - SEEK_TRACK_HEIGHT) * 0.5;
const SEEK_THUMB_SIZE: f32 = 8.0;
const SEEK_THUMB_TOP: f32 = (SEEK_HIT_HEIGHT - SEEK_THUMB_SIZE) * 0.5;

/// Cadence for live GPU updates ONLY while visible AND actively playing.
pub const SPECTRUM_TICK_SECS: f64 = 1.0 / 30.0;
pub const SCRUBBER_TICK_SECS: f64 = 0.10;

/// GPU-side live handles for the Music vertical slice.
///
/// Holds ONE reused [`Pixels`] slot and lock-free [`Live`] / [`LiveText`] bindings so high-
/// frequency spectrum motion, seek progression, and pointer scrubbing execute with zero view
/// rebuilds and zero Taffy relayouts.
pub struct MusicLiveVisuals {
    artwork: Pixels,
    spectrum_bars: [Live<[f32; 4]>; 4],
    seek_fill_rect: Live<[f32; 4]>,
    seek_thumb_rect: Live<[f32; 4]>,
    elapsed_label: LiveText,
    duration_label: LiveText,
    seek_track_width: f32,
    scrub_fraction: Option<f32>,
}

impl Default for MusicLiveVisuals {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicLiveVisuals {
    pub fn new() -> Self {
        let artwork = Pixels::new();
        artwork.set(1, 1, vec![0, 0, 0, 0]);
        Self {
            artwork,
            spectrum_bars: std::array::from_fn(|i| Live::new(spectrum_bar_rect(i, 4.5))),
            seek_fill_rect: Live::new([0.0, SEEK_TRACK_TOP, 0.0, SEEK_TRACK_HEIGHT]),
            seek_thumb_rect: Live::new([0.0, SEEK_THUMB_TOP, SEEK_THUMB_SIZE, SEEK_THUMB_SIZE]),
            elapsed_label: LiveText::new("0:00"),
            duration_label: LiveText::new("0:00"),
            seek_track_width: SEEK_TRACK_WIDTH,
            scrub_fraction: None,
        }
    }

    pub const fn is_scrubbing(&self) -> bool {
        self.scrub_fraction.is_some()
    }

    pub fn artwork_pixel_size(&self) -> (u32, u32) {
        self.artwork.size()
    }

    /// Uploads bounded (`<= 180×180`, `<= 126 KB`) straight-alpha RGBA8 pixels in place into
    /// the single reused GPU [`Pixels`] slot.
    pub fn set_artwork(&self, width: u32, height: u32, rgba: Vec<u8>) {
        self.artwork.set(width, height, rgba);
    }

    /// Reclaims GPU texture memory back to a 4-byte `1×1` transparent pixel on Deep Dormant.
    pub fn clear_artwork(&self) {
        self.artwork.set(1, 1, vec![0, 0, 0, 0]);
    }

    /// Synchronizes all `Live` spectrum bars, scrubber fill, thumb, and time labels from `track`
    /// at clock timestamp `now_secs` without allocating view trees.
    pub fn sync_from_track(&mut self, track: Option<&MediaTrack>, now_secs: f64) {
        match track {
            Some(t) => {
                if t.playback_state == PlaybackState::Playing {
                    self.tick_spectrum(now_secs);
                } else {
                    self.set_paused_spectrum();
                }
                if self.scrub_fraction.is_none() {
                    let elapsed = t.estimated_position_at(now_secs);
                    let frac = progress_fraction(elapsed, t.duration_secs);
                    self.apply_seek_visuals(frac, elapsed, t.duration_secs);
                }
            }
            None => {
                self.set_paused_spectrum();
                self.scrub_fraction = None;
                self.apply_seek_visuals(0.0, 0.0, 0.0);
            }
        }
    }

    /// Advances the 4-bar compact audio spectrum purely via GPU [`Live`] uniform writes.
    pub fn tick_spectrum(&self, now_secs: f64) {
        // Distinct harmonic frequencies & phases create an organic equalizer motion without FFT cost.
        const FREQS: [f64; 4] = [7.4, 10.6, 8.9, 12.1];
        const PHASES: [f64; 4] = [0.2, 1.7, 3.1, 4.6];
        const SUB_FREQS: [f64; 4] = [3.1, 4.3, 3.7, 5.2];

        for i in 0..4 {
            let primary = ((now_secs * FREQS[i] + PHASES[i]).sin() * 0.5 + 0.5) as f32;
            let secondary = ((now_secs * SUB_FREQS[i] + PHASES[i] * 0.6).cos() * 0.5 + 0.5) as f32;
            let energy = (0.65 * primary + 0.35 * secondary).clamp(0.0, 1.0);
            let h = 3.5 + energy * 10.0;
            let _ = self.spectrum_bars[i].set(spectrum_bar_rect(i, h));
        }
    }

    /// Sets calm resting bar heights for paused or idle compact states.
    pub fn set_paused_spectrum(&self) {
        for (i, &h) in SPECTRUM_PAUSED_HEIGHTS.iter().enumerate() {
            let _ = self.spectrum_bars[i].set(spectrum_bar_rect(i, h));
        }
    }

    /// Updates expanded seek bar fill, thumb position, and `LiveText` time labels while playing.
    pub fn tick_scrubber(&self, track: &MediaTrack, now_secs: f64) {
        if self.scrub_fraction.is_some() {
            return;
        }
        let elapsed = track.estimated_position_at(now_secs);
        let frac = progress_fraction(elapsed, track.duration_secs);
        self.apply_seek_visuals(frac, elapsed, track.duration_secs);
    }

    /// Handles pointer down/move/up dragging on the interactive seek scrubber.
    ///
    /// Returns `Some(target_position_secs)` when the drag finishes cleanly on `Phase::Up`.
    pub fn handle_scrub_drag(&mut self, drag: &Drag, duration_secs: f64) -> Option<f64> {
        let track_w = if drag.w > 1.0 {
            self.seek_track_width = drag.w;
            drag.w
        } else {
            self.seek_track_width
        };
        let frac = (drag.x / track_w.max(1.0)).clamp(0.0, 1.0);
        let preview_secs = f64::from(frac) * duration_secs.max(0.0);

        match drag.phase {
            Phase::Down | Phase::Move => {
                self.scrub_fraction = Some(frac);
                self.apply_seek_visuals(frac, preview_secs, duration_secs);
                None
            }
            Phase::Up => {
                self.scrub_fraction = None;
                if drag.cancelled() || duration_secs <= 0.0 {
                    None
                } else {
                    self.apply_seek_visuals(frac, preview_secs, duration_secs);
                    Some(preview_secs)
                }
            }
        }
    }

    fn apply_seek_visuals(&self, frac: f32, elapsed_secs: f64, duration_secs: f64) {
        let clamped = frac.clamp(0.0, 1.0);
        let fill_w = clamped * self.seek_track_width;
        let thumb_x = (fill_w - SEEK_THUMB_SIZE * 0.5)
            .clamp(0.0, (self.seek_track_width - SEEK_THUMB_SIZE).max(0.0));

        let _ = self
            .seek_fill_rect
            .set([0.0, SEEK_TRACK_TOP, fill_w, SEEK_TRACK_HEIGHT]);
        let _ =
            self.seek_thumb_rect
                .set([thumb_x, SEEK_THUMB_TOP, SEEK_THUMB_SIZE, SEEK_THUMB_SIZE]);
        let _ = self.elapsed_label.set(format_media_time(elapsed_secs));
        let _ = self.duration_label.set(format_media_time(duration_secs));
    }
}

fn spectrum_bar_rect(index: usize, height: f32) -> [f32; 4] {
    let clamped_h = height.clamp(2.5, SPECTRUM_HEIGHT);
    let x = index as f32 * SPECTRUM_BAR_STRIDE;
    let y = (SPECTRUM_HEIGHT - clamped_h) * 0.5;
    [x, y, SPECTRUM_BAR_WIDTH, clamped_h]
}

fn accent_color(accent: OklchAccent, alpha: f32) -> Color {
    let [r, g, b] = accent.to_linear_rgb();
    Color { r, g, b, a: alpha }
}

/// Renders the compact live-activity pill interior flanking the closed hardware notch:
/// mini rounded album art (`22×22 pt`) on the left wing and 4-bar GPU `Live` spectrum on the right.
pub fn compact_pill_view(state: &NotchShellState) -> El {
    let media = state.machine().media();
    let visuals = state.music_visuals();
    let accent = media.accent();
    let playing = media.is_playing();

    let left_wing = if media.has_artwork() {
        el().key(KEY_COMPACT_ART)
            .size(22.0, 22.0)
            .radius(5.5)
            .continuous_corners()
            .pixels_fit(&visuals.artwork, SurfaceFit::Fill)
            .border(0.75, Color::WHITE.alpha(0.14))
    } else {
        el().key(KEY_COMPACT_ART)
            .size(22.0, 22.0)
            .radius(5.5)
            .continuous_corners()
            .fill(accent_color(accent, 0.22))
            .border(0.75, accent_color(accent, 0.36))
            .center()
            .child(icon(&icons::MUSIC_NOTE_ICON, 11.5).color(accent_color(accent, 0.95)))
    };

    let bar_alpha = if playing { 0.94 } else { 0.45 };
    let bar_color = if media.track().is_some() {
        accent_color(accent, bar_alpha)
    } else {
        Color::WHITE.alpha(0.72)
    };

    let mut spectrum = el().key(KEY_COMPACT_SPECTRUM).size(16.0, SPECTRUM_HEIGHT);
    for (idx, live_bar) in visuals.spectrum_bars.iter().enumerate() {
        spectrum = spectrum.child(
            el().key(format!("music-spectrum-bar-{idx}"))
                .absolute(0.0, 0.0)
                .radius(1.25)
                .fill(bar_color)
                .live_rect(live_bar),
        );
    }

    row()
        .key("notch-compact-inner")
        .w_full()
        .h_full()
        .px(11.0)
        .items_center()
        .child(left_wing)
        .child(spacer())
        .child(spectrum)
}

/// Renders the left-column expanded Home Music player wrapped in [`rune::memo`] so high-
/// frequency `Live` seek updates and unrelated animation frames skip rebuilding this subtree.
pub fn expanded_player_view(state: &NotchShellState) -> El {
    let media = state.machine().media();
    memo(KEY_MUSIC_CARD, media.revision(), || {
        build_player_card(state)
    })
}

fn build_player_card(state: &NotchShellState) -> El {
    let media = state.machine().media();
    let Some(track) = media.track() else {
        return empty_player_card();
    };

    let visuals = state.music_visuals();
    let accent = media.accent();
    let playing = track.playback_state == PlaybackState::Playing;

    let artwork = if media.has_artwork() {
        el().key(KEY_EXPANDED_ART)
            .size(48.0, 48.0)
            .radius(9.5)
            .continuous_corners()
            .pixels_fit(&visuals.artwork, SurfaceFit::Fill)
            .border(1.0, Color::WHITE.alpha(0.14))
    } else {
        el().key(KEY_EXPANDED_ART)
            .size(48.0, 48.0)
            .radius(9.5)
            .continuous_corners()
            .fill(accent_color(accent, 0.22))
            .border(1.0, accent_color(accent, 0.36))
            .center()
            .child(icon(&icons::MUSIC_NOTE_ICON, 20.0).color(accent_color(accent, 0.92)))
    };

    let subtitle = if track.artist.is_empty() {
        track.provider.display_name().to_string()
    } else {
        track.artist.clone()
    };
    let status_text = if playing {
        track.provider.display_name()
    } else {
        "Paused"
    };

    let meta_col = col()
        .grow(1.0)
        .shrink()
        .justify_center()
        .gap(1.5)
        .child(
            text(if track.title.is_empty() {
                "Unknown Track"
            } else {
                &track.title
            })
            .font(TextStyle::new(12.5, 600.0))
            .color(Color::WHITE.alpha(0.95))
            .truncate(),
        )
        .child(
            text(subtitle)
                .font(TextStyle::new(10.5, 500.0))
                .color(Color::WHITE.alpha(0.56))
                .truncate(),
        )
        .child(
            text(status_text)
                .font(TextStyle::new(9.0, 600.0))
                .color(accent_color(accent, 0.88))
                .single_line(),
        );

    let top_row = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(artwork)
        .child(meta_col);

    // Interactive Live seek scrubber (zero view rebuilds while playing or scrubbing).
    let accent_bright = accent_color(accent, 0.96);
    let seek_track = el()
        .key(KEY_MUSIC_SEEK_BAR)
        .w(SEEK_TRACK_WIDTH)
        .h(SEEK_HIT_HEIGHT)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut NotchShellState, drag: &mut Drag, tx: &mut Tx| {
            s.handle_music_scrub_drag(drag, tx);
        })
        .child(
            el().absolute(0.0, SEEK_TRACK_TOP)
                .w(SEEK_TRACK_WIDTH)
                .h(SEEK_TRACK_HEIGHT)
                .radius(1.75)
                .fill(Color::WHITE.alpha(0.15)),
        )
        .child(
            el().key(KEY_MUSIC_SEEK_FILL)
                .absolute(0.0, 0.0)
                .radius(1.75)
                .fill(accent_bright)
                .live_rect(&visuals.seek_fill_rect),
        )
        .child(
            el().key(KEY_MUSIC_SEEK_THUMB)
                .absolute(0.0, 0.0)
                .radius(SEEK_THUMB_SIZE * 0.5)
                .fill(Color::WHITE)
                .live_rect(&visuals.seek_thumb_rect),
        );

    let elapsed_el = text("")
        .live_text(&visuals.elapsed_label)
        .font(TextStyle::new(9.5, 500.0))
        .color(Color::WHITE.alpha(0.52))
        .w(26.0)
        .single_line();

    let duration_el = text("")
        .live_text(&visuals.duration_label)
        .font(TextStyle::new(9.5, 500.0))
        .color(Color::WHITE.alpha(0.46))
        .w(26.0)
        .align(rune::Align::End)
        .single_line();

    let scrubber_row = row()
        .w_full()
        .h(SEEK_HIT_HEIGHT)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(elapsed_el)
        .child(seek_track)
        .child(duration_el);

    // Tactile transport bar (shuffle, previous, play/pause, next, repeat).
    let shuffle_btn = transport_icon_button(
        KEY_MUSIC_BTN_SHUFFLE,
        &icons::SHUFFLE_ICON,
        12.0,
        if track.shuffle {
            accent_bright
        } else {
            Color::WHITE.alpha(0.44)
        },
        MediaCommand::ToggleShuffle,
    );

    let prev_btn = transport_icon_button(
        KEY_MUSIC_BTN_PREV,
        &icons::PREV_TRACK_ICON,
        13.0,
        Color::WHITE.alpha(0.86),
        MediaCommand::PreviousTrack,
    );

    let play_pause_btn = el()
        .key(KEY_MUSIC_BTN_PLAY_PAUSE)
        .size(24.0, 24.0)
        .radius(12.0)
        .fill(Color::WHITE.alpha(0.16))
        .hover(Color::WHITE.alpha(0.25))
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(|s: &mut NotchShellState, tx| {
            let now = tx.clock();
            s.dispatch(
                PlatformEvent::MediaTransport {
                    command: MediaCommand::PlayPause,
                    now_secs: now,
                },
                tx,
            );
        })
        .child(
            icon(
                if playing {
                    &icons::PAUSE_ICON
                } else {
                    &icons::PLAY_ICON
                },
                11.5,
            )
            .color(Color::WHITE),
        );

    let next_btn = transport_icon_button(
        KEY_MUSIC_BTN_NEXT,
        &icons::NEXT_TRACK_ICON,
        13.0,
        Color::WHITE.alpha(0.86),
        MediaCommand::NextTrack,
    );

    let (repeat_icon, repeat_color) = match track.repeat {
        RepeatMode::Off => (&icons::REPEAT_ICON, Color::WHITE.alpha(0.44)),
        RepeatMode::All => (&icons::REPEAT_ICON, accent_bright),
        RepeatMode::One => (&icons::REPEAT_ONE_ICON, accent_bright),
    };
    let repeat_btn = transport_icon_button(
        KEY_MUSIC_BTN_REPEAT,
        repeat_icon,
        12.0,
        repeat_color,
        MediaCommand::CycleRepeat,
    );

    let transport_row = row()
        .w_full()
        .h(24.0)
        .items_center()
        .justify_evenly()
        .child(shuffle_btn)
        .child(prev_btn)
        .child(play_pause_btn)
        .child(next_btn)
        .child(repeat_btn);

    // Single-pass ambient OKLCH radial gradient glow (ZERO offscreen blur layers!).
    let glow_stops = [
        (0.0, accent_color(accent, 0.30)),
        (0.50, accent_color(accent, 0.10)),
        (1.0, Color::WHITE.alpha(0.045)),
    ];

    col()
        .grow(1.0)
        .shrink()
        .h_full()
        .px(12.0)
        .py(8.0)
        .radius(14.0)
        .continuous_corners()
        .radial_gradient([0.16, 0.28], RadialRadius([0.92, 1.20]), glow_stops)
        .border(1.0, accent_color(accent, 0.18))
        .justify_between()
        .gap(4.0)
        .child(top_row)
        .child(scrubber_row)
        .child(transport_row)
}

fn transport_icon_button(
    key: &'static str,
    glyph: &'static rune::Icon,
    icon_size: f32,
    tint: Color,
    command: MediaCommand,
) -> El {
    el().key(key)
        .size(22.0, 22.0)
        .radius(7.0)
        .hover(Color::WHITE.alpha(0.11))
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            let now = tx.clock();
            s.dispatch(
                PlatformEvent::MediaTransport {
                    command,
                    now_secs: now,
                },
                tx,
            );
        })
        .child(icon(glyph, icon_size).color(tint))
}

fn empty_player_card() -> El {
    col()
        .grow(1.0)
        .shrink()
        .h_full()
        .px(14.0)
        .py(12.0)
        .radius(14.0)
        .continuous_corners()
        .fill(Color::WHITE.alpha(0.045))
        .border(1.0, Color::WHITE.alpha(0.07))
        .justify_center()
        .items_start()
        .gap(4.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icon(&icons::MUSIC_NOTE_ICON, 13.0).color(Color::WHITE.alpha(0.62)))
                .child(
                    text("Now Playing")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(Color::WHITE.alpha(0.90))
                        .single_line(),
                ),
        )
        .child(
            text("No active media session")
                .font(TextStyle::new(10.5, 400.0))
                .color(Color::WHITE.alpha(0.48))
                .single_line(),
        )
}
