//! Zero-blur declarative Music live activity pill and expanded Home player.
//!
//! GPU & memory invariants:
//! - Reuses ONE single [`rune::Pixels`] slot shared across compact mini artwork (`24×24 pt`)
//!   and expanded album cover (`56×56 pt`), trimmed back to a 4-byte `1×1` texture on Deep Dormant.
//! - Draws directly on the near-black notch canvas: no card fill, border or padding. One 1 px
//!   hairline lives on the shell, not around the player.
//! - Runs a silky 1.8-second kinetic 30 Hz equalizer burst via [`rune::Live`] uniforms
//!   (`tx.live_only()`) whenever playback starts, resumes, changes track, or enters compact mode,
//!   then settles onto a poised track-seeded harmonic equilibrium waveform (`0` continuous GPU
//!   wakes/s) so Apple Silicon Metal driver pools reclaim cleanly.

use glance_core::display::NotchDimensions;
use std::cell::Cell;

use glance_core::media::{
    MediaCommand, MediaLabels, MediaTrack, PlaybackClock, PlaybackState, RepeatMode,
    format_media_time, progress_fraction,
};
use glance_core::media_time::{
    COMPACT_TIME_ROW_GAP, COMPACT_TIME_SLASH_WIDTH, SEEK_TIME_FONT_SIZE, UNKNOWN_MEDIA_TIME_TEXT,
    compact_time_available_width, compact_time_row_layout, media_time_label_width,
};
use glance_core::motion::MotionSpec;
use glance_core::platform::PlatformEvent;
use glance_core::telemetry::set_artwork_rgba_bytes;
use rune::{
    Color, Cursor, Drag, El, Live, LiveText, Phase, Pixels, SurfaceFit, Transition, Tx, col, el,
    memo, row, spacer, text,
};

use crate::notch_shell::NotchShellState;
use crate::{icons, theme};

pub const KEY_COMPACT_ART: &str = "music-compact-art";
pub const KEY_COMPACT_TITLE: &str = "music-compact-title";
pub const KEY_COMPACT_ARTIST: &str = "music-compact-artist";
pub const KEY_COMPACT_SPECTRUM: &str = "music-compact-spectrum";
pub const KEY_COMPACT_META: &str = "music-compact-meta";
pub const KEY_COMPACT_TIME: &str = "music-compact-time";
pub const KEY_COMPACT_ELAPSED: &str = "music-compact-elapsed";
pub const KEY_COMPACT_SLASH: &str = "music-compact-slash";
pub const KEY_COMPACT_DURATION: &str = "music-compact-duration";
pub const KEY_MUSIC_CARD: &str = "slot-media";
pub const KEY_EXPANDED_ART: &str = "music-expanded-art";
pub const KEY_MUSIC_FALLBACK_ART: &str = "music-fallback-art";
pub const KEY_MUSIC_META_SUBTITLE: &str = "music-meta-subtitle";
pub const KEY_MUSIC_SOURCE_LABEL: &str = "music-source-label";
pub const KEY_MUSIC_SEEK_BAR: &str = "music-seek-bar";
pub const KEY_MUSIC_SEEK_FILL: &str = "music-seek-fill";
pub const KEY_MUSIC_SEEK_THUMB: &str = "music-seek-thumb";
pub const KEY_MUSIC_SEEK_ELAPSED: &str = "music-seek-elapsed";
pub const KEY_MUSIC_SEEK_DURATION: &str = "music-seek-duration";
pub const KEY_MUSIC_EMPTY_ROW: &str = "music-empty-row";
pub const KEY_MUSIC_EMPTY_SUBTITLE: &str = "music-empty-subtitle";
pub const KEY_MUSIC_BTN_SHUFFLE: &str = "music-btn-shuffle";
pub const KEY_MUSIC_BTN_PREV: &str = "music-btn-prev";
pub const KEY_MUSIC_BTN_PLAY_PAUSE: &str = "music-btn-play-pause";
pub const KEY_MUSIC_BTN_NEXT: &str = "music-btn-next";
pub const KEY_MUSIC_BTN_REPEAT: &str = "music-btn-repeat";

/// Width of the cardless media pane (54% of the expanded core's `566 pt` content row).
pub const MEDIA_PANE_WIDTH: f32 = 300.0;

/// Width of the player's centered content block inside [`MEDIA_PANE_WIDTH`].
///
/// The block is centered with equal `15 pt` gutters on both sides of the pane, so the art +
/// meta row, seek row and transport share one optical axis without a card or divider.
pub const PLAYER_CONTENT_WIDTH: f32 = 270.0;

/// Gap between a time label and the seek track, on each side.
pub const SEEK_ROW_GAP: f32 = 6.0;

/// Exact compact 3-bar spectrum geometry.
const SPECTRUM_BARS: usize = 3;
const SPECTRUM_HEIGHT: f32 = 13.0;
const SPECTRUM_BAR_WIDTH: f32 = 2.5;
const SPECTRUM_BAR_STRIDE: f32 = 4.5;
const SPECTRUM_PAUSED_HEIGHTS: [f32; SPECTRUM_BARS] = [3.8, 5.2, 3.4];
const SPECTRUM_DEFAULT_PLAYING_HEIGHTS: [f32; SPECTRUM_BARS] = [6.5, 11.0, 5.5];

const COMPACT_ART_SIZE: f32 = 24.0;
const COMPACT_INNER_PAD: f32 = 12.0;
const COMPACT_GAP: f32 = 7.0;
/// Clearance between the real hardware notch edge and the compact cover. The notch width is
/// display-reported (the reference 14" reports 220 pt, not the 202 pt synthetic fallback), so
/// a cover placed exactly at the computed housing edge still catches the rounded black lip.
const COMPACT_NOTCH_GAP: f32 = 8.0;
const COMPACT_META_MIN_WIDTH: f32 = 40.0;

/// Seek track width inside the centered player block (`270 pt` minus labels and both gaps).
pub const SEEK_TRACK_WIDTH: f32 =
    PLAYER_CONTENT_WIDTH - 2.0 * SEEK_LABEL_WIDTH - 2.0 * SEEK_ROW_GAP;
const SEEK_HIT_HEIGHT: f32 = 14.0;
const SEEK_TRACK_HEIGHT: f32 = 2.0;
const SEEK_TRACK_TOP: f32 = (SEEK_HIT_HEIGHT - SEEK_TRACK_HEIGHT) * 0.5;
const SEEK_THUMB_SIZE: f32 = 6.0;
const SEEK_THUMB_TOP: f32 = (SEEK_HIT_HEIGHT - SEEK_THUMB_SIZE) * 0.5;

/// Cadence for the compact equalizer's kinetic intro burst (`30 Hz` via `tx.live_only()`).
pub const SPECTRUM_TICK_SECS: f64 = 1.0 / 30.0;

/// Width of each tabular time label beside the interactive seek track (`30 pt`).
pub const SEEK_LABEL_WIDTH: f32 = 30.0;

/// GPU-side live handles for the Music vertical slice.
///
/// Holds ONE reused [`Pixels`] slot and lock-free [`Live`] / [`LiveText`] bindings so kinetic
/// equalizer bursts, seek progression, and 120 Hz pointer scrubbing execute with zero view
/// rebuilds and zero Taffy relayouts.
pub struct MusicLiveVisuals {
    artwork: Pixels,
    spectrum_bars: [Live<[f32; 4]>; SPECTRUM_BARS],
    /// `0` while the native AppKit layer owns the compact left wing (bars + time), `1` while
    /// the Rune fallback draws it. A `Live` value so taking/returning ownership never rebuilds.
    compact_left_opacity: Live<f32>,
    seek_fill_rect: Live<[f32; 4]>,
    seek_thumb_rect: Live<[f32; 4]>,
    seek_visual_opacity: Live<f32>,
    elapsed_label: LiveText,
    duration_label: LiveText,
    seek_track_width: Cell<f32>,
    scrub_fraction: Option<f32>,
    spectrum_burst_until: Option<f64>,
    spectrum_settle_blend_secs: f64,
    settled_playing_heights: [f32; SPECTRUM_BARS],
    last_playing_track_id: Option<String>,
    was_playing: bool,
    artwork_fingerprint: Option<u64>,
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
            compact_left_opacity: Live::new(1.0),
            seek_fill_rect: Live::new([0.0, SEEK_TRACK_TOP, 0.0, SEEK_TRACK_HEIGHT]),
            seek_thumb_rect: Live::new([0.0, SEEK_THUMB_TOP, SEEK_THUMB_SIZE, SEEK_THUMB_SIZE]),
            seek_visual_opacity: Live::new(1.0),
            elapsed_label: LiveText::new("0:00"),
            duration_label: LiveText::new("0:00"),
            seek_track_width: Cell::new(SEEK_TRACK_WIDTH),
            scrub_fraction: None,
            spectrum_burst_until: None,
            spectrum_settle_blend_secs: MotionSpec::STANDARD.spectrum_settle_blend_secs,
            settled_playing_heights: SPECTRUM_DEFAULT_PLAYING_HEIGHTS,
            last_playing_track_id: None,
            was_playing: false,
            artwork_fingerprint: None,
        }
    }

    pub const fn is_scrubbing(&self) -> bool {
        self.scrub_fraction.is_some()
    }

    pub const fn has_spectrum_burst(&self) -> bool {
        self.spectrum_burst_until.is_some()
    }

    /// Opacity of the Rune seek fill/thumb/time labels (`0` while the native layer covers them,
    /// `1` while dragging or when no native layer accepted the update).
    pub fn seek_visual_opacity(&self) -> f32 {
        self.seek_visual_opacity.get()
    }

    /// Hides or restores the Rune seek visuals as one GPU-only `Live` update.
    pub fn set_native_seek_visible(&self, native_visible: bool) {
        let _ = self
            .seek_visual_opacity
            .set(if native_visible { 0.0 } else { 1.0 });
    }

    /// Opacity of the Rune compact left wing (`0` while the native layer owns it).
    pub fn compact_left_opacity(&self) -> f32 {
        self.compact_left_opacity.get()
    }

    /// Hides or restores the Rune compact left wing as one GPU-only `Live` update.
    pub fn set_native_compact_visible(&self, native_visible: bool) {
        let _ = self
            .compact_left_opacity
            .set(if native_visible { 0.0 } else { 1.0 });
    }

    pub fn is_spectrum_burst_active(&self, now_secs: f64) -> bool {
        self.spectrum_burst_until
            .is_some_and(|until| now_secs + 1e-6 < until)
    }

    pub fn disarm_spectrum_burst(&mut self) {
        self.spectrum_burst_until = None;
    }

    /// Shortens an in-flight intro burst to at most `max_secs` from `now_secs`.
    ///
    /// When Reduce Motion turns on mid-burst, the burst may not restart or extend: it only
    /// finishes on the reduced feedback window. `min` keeps repeated calls idempotent.
    pub fn clamp_spectrum_burst(&mut self, now_secs: f64, max_secs: f64) {
        if let Some(until) = self.spectrum_burst_until {
            self.spectrum_burst_until = Some(until.min(now_secs + max_secs.max(0.0)));
        }
    }

    pub fn artwork_pixel_size(&self) -> (u32, u32) {
        self.artwork.size()
    }

    pub const fn artwork_fingerprint(&self) -> Option<u64> {
        self.artwork_fingerprint
    }

    /// Uploads bounded (`<= 180×180`, `<= 126 KB`) straight-alpha RGBA8 pixels in place into
    /// the single reused GPU [`Pixels`] slot and reports exact bytes to `procwatch`.
    pub fn set_artwork(&mut self, width: u32, height: u32, rgba: Vec<u8>, fingerprint: u64) {
        set_artwork_rgba_bytes(rgba.len());
        self.artwork.set(width, height, rgba);
        self.artwork_fingerprint = Some(fingerprint);
    }

    /// Reclaims GPU texture memory back to a 4-byte `1×1` transparent pixel on Deep Dormant,
    /// skipping redundant uploads when already trimmed so `ImageAtlas` slots never churn.
    pub fn clear_artwork(&mut self) {
        set_artwork_rgba_bytes(0);
        self.artwork_fingerprint = None;
        if self.artwork.size() != (1, 1) {
            self.artwork.set(1, 1, vec![0, 0, 0, 0]);
        }
    }

    /// Arms a fresh kinetic equalizer intro burst seeded by `track_id`, sized by the
    /// shared [`MotionSpec`] duration.
    pub fn arm_spectrum_burst(&mut self, now_secs: f64, track_id: &str, burst_secs: f64) {
        self.settled_playing_heights = track_harmonic_heights(track_id);
        self.spectrum_burst_until = Some(now_secs + burst_secs.max(0.0));
        let _ = self.tick_spectrum(now_secs);
    }

    /// Synchronizes all `Live` spectrum bars, scrubber fill, thumb, and time labels from `track`
    /// at clock timestamp `now_secs` without allocating view trees.
    ///
    /// `native_compact` suppresses the Rune 30 Hz intro burst: the native AppKit layer owns the
    /// compact left wing and animates the bars in the window server, so the app must not arm a
    /// single spectrum tick.
    pub fn sync_from_track(
        &mut self,
        track: Option<&MediaTrack>,
        now_secs: f64,
        entered_compact_music: bool,
        clock: Option<&PlaybackClock>,
        motion: MotionSpec,
        native_compact: bool,
    ) {
        self.spectrum_settle_blend_secs = motion.spectrum_settle_blend_secs.max(1e-6);
        match track {
            Some(t) => {
                if t.playback_state == PlaybackState::Playing {
                    let track_changed =
                        self.last_playing_track_id.as_deref() != Some(t.track_id.as_str());
                    let should_burst = !self.was_playing || track_changed || entered_compact_music;
                    self.was_playing = true;
                    if track_changed {
                        self.last_playing_track_id = Some(t.track_id.clone());
                        self.settled_playing_heights = track_harmonic_heights(&t.track_id);
                    }
                    if native_compact {
                        self.spectrum_burst_until = None;
                        self.set_settled_playing_spectrum();
                    } else if should_burst {
                        self.arm_spectrum_burst(now_secs, &t.track_id, motion.spectrum_burst_secs);
                    } else if self.spectrum_burst_until.is_some() {
                        let _ = self.tick_spectrum(now_secs);
                    } else {
                        self.set_settled_playing_spectrum();
                    }
                } else {
                    self.was_playing = false;
                    self.spectrum_burst_until = None;
                    self.set_paused_spectrum();
                }

                if self.scrub_fraction.is_none() {
                    let (elapsed, elapsed_known) = match clock {
                        Some(clock) => (clock.elapsed_at(now_secs), clock.position_known()),
                        None => (t.estimated_position_at(now_secs), t.position_known),
                    };
                    let duration_known = t.duration_secs.is_finite() && t.duration_secs > 0.0;
                    let frac = progress_fraction(elapsed, t.duration_secs);
                    self.apply_seek_visuals(
                        frac,
                        elapsed,
                        t.duration_secs,
                        elapsed_known,
                        duration_known,
                    );
                }
            }
            None => {
                self.was_playing = false;
                self.last_playing_track_id = None;
                self.spectrum_burst_until = None;
                self.set_paused_spectrum();
                self.scrub_fraction = None;
                self.apply_seek_visuals(0.0, 0.0, 0.0, false, false);
            }
        }
    }

    /// Advances the 3-bar compact audio spectrum purely via GPU [`Live`] uniform writes.
    ///
    /// Returns `true` while the kinetic 1.8 s intro burst is still active and needs another tick;
    /// returns `false` once settled cleanly onto the poised track-seeded harmonic equilibrium.
    pub fn tick_spectrum(&mut self, now_secs: f64) -> bool {
        const EPS: f64 = 1e-6;
        // Distinct harmonic frequencies & phases create an organic equalizer motion without FFT cost.
        const FREQS: [f64; SPECTRUM_BARS] = [7.4, 10.6, 8.9];
        const PHASES: [f64; SPECTRUM_BARS] = [0.2, 1.7, 3.1];
        const SUB_FREQS: [f64; SPECTRUM_BARS] = [3.1, 4.3, 3.7];

        let Some(until) = self.spectrum_burst_until else {
            self.set_settled_playing_spectrum();
            return false;
        };

        if now_secs + EPS >= until {
            self.spectrum_burst_until = None;
            self.set_settled_playing_spectrum();
            return false;
        }

        let remaining = (until - now_secs).max(0.0);
        let blend_secs = self.spectrum_settle_blend_secs;
        let settle_blend = if remaining < blend_secs {
            let t = (1.0 - remaining / blend_secs).clamp(0.0, 1.0) as f32;
            // Smoothstep ease-out into the poised harmonic equilibrium (zero snap).
            t * t * (3.0 - 2.0 * t)
        } else {
            0.0
        };

        for i in 0..SPECTRUM_BARS {
            let primary = ((now_secs * FREQS[i] + PHASES[i]).sin() * 0.5 + 0.5) as f32;
            let secondary = ((now_secs * SUB_FREQS[i] + PHASES[i] * 0.6).cos() * 0.5 + 0.5) as f32;
            let energy = (0.65 * primary + 0.35 * secondary).clamp(0.0, 1.0);
            let live_h = 3.5 + energy * 9.5;
            let target_h = self.settled_playing_heights[i];
            let h = live_h + (target_h - live_h) * settle_blend;
            let _ = self.spectrum_bars[i].set(spectrum_bar_rect(i, h));
        }
        true
    }

    /// Sets the poised, track-seeded harmonic equilibrium heights when playing at rest.
    pub fn set_settled_playing_spectrum(&self) {
        for (i, &h) in self.settled_playing_heights.iter().enumerate() {
            let _ = self.spectrum_bars[i].set(spectrum_bar_rect(i, h));
        }
    }

    /// Sets calm resting bar heights for paused or idle compact states.
    pub fn set_paused_spectrum(&self) {
        for (i, &h) in SPECTRUM_PAUSED_HEIGHTS.iter().enumerate() {
            let _ = self.spectrum_bars[i].set(spectrum_bar_rect(i, h));
        }
    }

    /// The laid-out seek track width for the current label format.
    pub fn seek_track_width(&self) -> f32 {
        self.seek_track_width.get()
    }

    /// Records the dynamic track width from the expanded player layout.
    pub fn set_seek_track_width(&self, width: f32) {
        self.seek_track_width.set(width.max(1.0));
    }

    /// Handles pointer down/move/up dragging on the interactive seek scrubber at full 120 Hz.
    ///
    /// Returns `Some(target_position_secs)` when the drag finishes cleanly on `Phase::Up`.
    pub fn handle_scrub_drag(&mut self, drag: &Drag, duration_secs: f64) -> Option<f64> {
        let track_w = if drag.w > 1.0 {
            self.seek_track_width.set(drag.w);
            drag.w
        } else {
            self.seek_track_width.get()
        };
        let frac = (drag.x / track_w.max(1.0)).clamp(0.0, 1.0);
        let preview_secs = f64::from(frac) * duration_secs.max(0.0);

        let duration_known = duration_secs.is_finite() && duration_secs > 0.0;
        match drag.phase {
            Phase::Down | Phase::Move => {
                self.scrub_fraction = Some(frac);
                self.apply_seek_visuals(frac, preview_secs, duration_secs, true, duration_known);
                None
            }
            Phase::Up => {
                self.scrub_fraction = None;
                if drag.cancelled() || !duration_known {
                    self.apply_seek_visuals(frac, preview_secs, duration_secs, true, false);
                    None
                } else {
                    self.apply_seek_visuals(frac, preview_secs, duration_secs, true, true);
                    Some(preview_secs)
                }
            }
        }
    }

    fn apply_seek_visuals(
        &self,
        frac: f32,
        elapsed_secs: f64,
        duration_secs: f64,
        elapsed_known: bool,
        duration_known: bool,
    ) {
        let clamped = frac.clamp(0.0, 1.0);
        let track_width = self.seek_track_width.get();
        let progress_known = elapsed_known && duration_known;
        let fill_w = if progress_known {
            clamped * track_width
        } else {
            0.0
        };
        let thumb_x =
            (fill_w - SEEK_THUMB_SIZE * 0.5).clamp(0.0, (track_width - SEEK_THUMB_SIZE).max(0.0));

        let _ = self
            .seek_fill_rect
            .set([0.0, SEEK_TRACK_TOP, fill_w, SEEK_TRACK_HEIGHT]);
        // An unknown position/duration has no trustworthy progress: hide the thumb too.
        let _ = self.seek_thumb_rect.set(if progress_known {
            [thumb_x, SEEK_THUMB_TOP, SEEK_THUMB_SIZE, SEEK_THUMB_SIZE]
        } else {
            [0.0, SEEK_THUMB_TOP, 0.0, 0.0]
        });
        let _ = self.elapsed_label.set(if elapsed_known {
            format_media_time(elapsed_secs)
        } else {
            UNKNOWN_MEDIA_TIME_TEXT.to_string()
        });
        let _ = self.duration_label.set(if duration_known {
            format_media_time(duration_secs)
        } else {
            UNKNOWN_MEDIA_TIME_TEXT.to_string()
        });
    }
}

/// Computes a deterministic, musical 3-bar equilibrium chord seeded by `track_id`.
fn track_harmonic_heights(track_id: &str) -> [f32; SPECTRUM_BARS] {
    glance_core::media_time::compact_track_harmonic_heights(track_id)
}

fn spectrum_bar_rect(index: usize, height: f32) -> [f32; 4] {
    let clamped_h = height.clamp(2.5, SPECTRUM_HEIGHT);
    let x = index as f32 * SPECTRUM_BAR_STRIDE;
    let y = (SPECTRUM_HEIGHT - clamped_h) * 0.5;
    [x, y, SPECTRUM_BAR_WIDTH, clamped_h]
}

/// Renders the compact live-activity pill interior flanking the closed hardware notch:
/// a 3-bar GPU `Live` spectrum and an elapsed/duration readout on the left wing, then the
/// right-wing metadata group with the mini album art (`24×24 pt`) on its left and a
/// left-aligned two-line title/artist beside it.
pub fn compact_pill_view(state: &NotchShellState) -> El {
    let media = state.machine().media();
    let visuals = state.music_visuals();
    let playing = media.is_playing();
    let track = media.track();

    let geometry = state.machine().geometry();
    let layout = state.machine().app_config().compact_pill_layout;
    let minimal = layout == glance_core::config::CompactPillLayout::Minimal;
    let compact = NotchDimensions::compact_pill_for_layout(geometry, layout);
    let wing_width = ((compact.core_width - geometry.width) * 0.5).max(0.0);
    // Keep the whole metadata group outside the actual hardware housing, then let the
    // title/artist ellipsize inside the remaining outer padding. A fixed 80 pt column only
    // fits the synthetic 202 pt notch; real 14"/16" hardware is wider.
    let meta_width =
        (wing_width - COMPACT_INNER_PAD - COMPACT_ART_SIZE - COMPACT_GAP - COMPACT_NOTCH_GAP)
            .max(COMPACT_META_MIN_WIDTH);

    let artwork = if media.has_artwork() {
        el().key(KEY_COMPACT_ART)
            .size(24.0, 24.0)
            .radius(4.0)
            .continuous_corners()
            .pixels_fit(&visuals.artwork, SurfaceFit::Fill)
    } else if let Some(fallback) = media.fallback_cover() {
        el().key(KEY_MUSIC_FALLBACK_ART)
            .size(24.0, 24.0)
            .radius(4.0)
            .continuous_corners()
            .fill(theme::harmonize_artwork_accent(fallback.accent, 0.32))
            .center()
            .child(
                text(fallback.initial.as_str())
                    .font(theme::heading(11.0, 600.0))
                    .color(theme::notch::ink_primary().alpha(0.92))
                    .single_line(),
            )
    } else {
        el().key(KEY_COMPACT_ART)
            .size(24.0, 24.0)
            .radius(4.0)
            .continuous_corners()
            .fill(theme::notch::surface_raised())
            .center()
            .child(icons::icon(
                &icons::MUSIC_NOTE_ICON,
                12.0,
                theme::notch::ink_secondary(),
            ))
    };

    let labels = track.map(MediaLabels::from_track);
    let title = labels
        .as_ref()
        .map_or("Now Playing", |labels| labels.compact_title.as_str());
    // Browser videos often omit the artist. Show the reporting source instead of leaving a
    // blank second line; the source is always non-empty ("Google Chrome", "Now Playing").
    let artist = labels
        .as_ref()
        .map_or("", |labels| labels.subtitle.as_str());

    let meta = col()
        .key(KEY_COMPACT_META)
        .w(meta_width)
        .items_start()
        .justify_center()
        .gap(0.5)
        .child(
            text(title)
                .key(KEY_COMPACT_TITLE)
                .font(theme::body(10.5, 600.0))
                .color(theme::notch::ink_primary())
                .align(rune::Align::Start)
                .truncate(),
        )
        .child(
            text(artist)
                .key(KEY_COMPACT_ARTIST)
                .font(theme::body(9.0, 400.0))
                .color(theme::notch::ink_tertiary())
                .align(rune::Align::Start)
                .truncate(),
        );

    let bar_color = if playing {
        theme::notch::accent()
    } else {
        theme::notch::ink_tertiary().alpha(0.70)
    };

    let mut spectrum = el()
        .key(KEY_COMPACT_SPECTRUM)
        .size(
            SPECTRUM_BAR_STRIDE * (SPECTRUM_BARS as f32 - 1.0) + SPECTRUM_BAR_WIDTH,
            SPECTRUM_HEIGHT,
        )
        .live_opacity(&visuals.compact_left_opacity)
        .motion(crate::to_rune_spring(
            state.motion_spec_for(state.reduced_motion()).media_spectrum,
        ))
        .on_layout_tx(|s: &mut NotchShellState, rect: [f32; 4], tx| {
            s.set_compact_spectrum_layout(rect, tx);
        });
    for (idx, live_bar) in visuals.spectrum_bars.iter().enumerate() {
        spectrum = spectrum.child(
            el().key(format!("music-spectrum-bar-{idx}"))
                .absolute(0.0, 0.0)
                .radius(1.25)
                .fill(bar_color)
                .live_rect(live_bar),
        );
    }

    let duration_known =
        track.is_some_and(|t| t.duration_secs.is_finite() && t.duration_secs > 0.0);
    let duration_secs = track.map_or(0.0, |track| track.duration_secs);
    // The left wing reads outward-to-inward: 12 pt inset, 3 bars, flexible spacer, then the
    // time cluster right-aligned 12 pt before the centered camera housing.
    let left_wing_content_width = (wing_width - COMPACT_INNER_PAD - COMPACT_INNER_PAD).max(0.0);
    let spectrum_width = SPECTRUM_BAR_STRIDE * (SPECTRUM_BARS as f32 - 1.0) + SPECTRUM_BAR_WIDTH;
    let available_time_width =
        compact_time_available_width(left_wing_content_width, spectrum_width);
    let duration_text = duration_known.then(|| format_media_time(duration_secs));
    // One rule owns the row's pieces: the Rune fallback and the native layer share these exact
    // boxes. The elapsed box is right-aligned, the slash follows it and the duration hugs its
    // own text, so the three read as the expanded card's `33:34 / 1:00:09`.
    let time_layout = compact_time_row_layout(
        0.0,
        0.0,
        0.0,
        "",
        duration_text.as_deref(),
        duration_secs,
        available_time_width,
    );
    let time_font_size = time_layout.font_size;
    let time_label_width = time_layout.elapsed.width;
    let mut time_cluster = row()
        .key(KEY_COMPACT_TIME)
        .items_center()
        .gap(COMPACT_TIME_ROW_GAP)
        .on_layout_tx(|s: &mut NotchShellState, rect: [f32; 4], tx| {
            s.set_compact_time_layout(rect, tx);
        })
        .child(
            text("")
                .key(KEY_COMPACT_ELAPSED)
                .live_text(&visuals.elapsed_label)
                .font(theme::number(time_font_size, 500.0))
                .color(theme::notch::ink_secondary())
                .w(time_label_width)
                .align(rune::Align::End)
                .single_line()
                .live_opacity(&visuals.compact_left_opacity),
        );
    if let Some(duration_box) = time_layout.duration {
        time_cluster = time_cluster
            .child(
                text("/")
                    .key(KEY_COMPACT_SLASH)
                    .font(theme::number(time_font_size, 500.0))
                    .color(theme::notch::ink_tertiary())
                    .w(COMPACT_TIME_SLASH_WIDTH)
                    .align(rune::Align::Center)
                    .single_line()
                    .live_opacity(&visuals.compact_left_opacity),
            )
            .child(
                text("")
                    .key(KEY_COMPACT_DURATION)
                    .live_text(&visuals.duration_label)
                    .font(theme::number(time_font_size, 500.0))
                    .color(theme::notch::ink_tertiary())
                    .w(duration_box.width)
                    .align(rune::Align::Start)
                    .single_line()
                    .live_opacity(&visuals.compact_left_opacity),
            );
    }
    let left_wing = if minimal {
        // Tight wing: the 3 synth bars alone, centred in the 24 pt content column.
        row()
            .w(left_wing_content_width)
            .justify_center()
            .items_center()
            .child(spectrum)
    } else {
        row()
            .w(left_wing_content_width)
            .items_center()
            .child(spectrum)
            .child(spacer())
            .child(time_cluster)
    };

    // No presence transition on the subtree root: when the whole pill leaves (the
    // compact->expanded crossfade takes over in the pinned overlay, or the shell
    // parks), the wings must unmount in the same frame instead of playing Rune's
    // default 0.24 s exit fade while their parented rect slides with the flexing
    // core (the REG-T185-1 left-slide ghost). Descendants keep their own mount
    // fades when the pill itself first appears.
    let mut root = row()
        .key("notch-compact-inner")
        .transition(Transition::none())
        .label(
            media
                .track()
                .map(|track| track.resolved_source_label().to_string())
                .unwrap_or_else(|| "Music".to_string()),
        )
        .w_full()
        .h_full()
        .px(12.0)
        .items_center()
        .gap(7.0)
        .child(left_wing)
        .child(spacer())
        .child(artwork);
    if !minimal {
        root = root.child(meta);
    }
    root
}

/// Renders the centered expanded Home Music player wrapped in [`rune::memo`] so high-
/// frequency `Live` seek updates and unrelated animation frames skip rebuilding this subtree.
pub fn expanded_player_view(state: &NotchShellState) -> El {
    let media = state.machine().media();
    memo(KEY_MUSIC_CARD, media.revision(), || {
        build_player_pane(state)
    })
}

fn build_player_pane(state: &NotchShellState) -> El {
    let media = state.machine().media();
    let Some(track) = media.track() else {
        return empty_player_pane();
    };

    let visuals = state.music_visuals();
    let playing = track.playback_state == PlaybackState::Playing;

    let artwork = if media.has_artwork() {
        el().key(KEY_EXPANDED_ART)
            .size(56.0, 56.0)
            .radius(6.0)
            .continuous_corners()
            .pixels_fit(&visuals.artwork, SurfaceFit::Fill)
    } else if let Some(fallback) = media.fallback_cover() {
        el().key(KEY_MUSIC_FALLBACK_ART)
            .size(56.0, 56.0)
            .radius(6.0)
            .continuous_corners()
            .fill(theme::harmonize_artwork_accent(fallback.accent, 0.34))
            .center()
            .child(
                text(fallback.initial.as_str())
                    .font(theme::heading(22.0, 600.0))
                    .color(theme::notch::ink_primary().alpha(0.92))
                    .single_line(),
            )
    } else {
        el().key(KEY_EXPANDED_ART)
            .size(56.0, 56.0)
            .radius(6.0)
            .continuous_corners()
            .fill(theme::notch::surface_raised())
            .center()
            .child(icons::icon(
                &icons::MUSIC_NOTE_ICON,
                22.0,
                theme::notch::ink_secondary(),
            ))
    };

    let labels = MediaLabels::from_track(track);
    let subtitle = labels.subtitle.as_str();
    let status_text = labels.status.as_str();

    let source_row = row()
        .items_center()
        .gap(5.0)
        .child(el().size(3.0, 3.0).radius(1.5).fill(if playing {
            theme::notch::accent()
        } else {
            theme::notch::ink_tertiary()
        }))
        .child(
            text(status_text)
                .key(KEY_MUSIC_SOURCE_LABEL)
                .font(theme::body(9.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        );

    let meta_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .justify_center()
        .gap(2.0)
        .child(
            text(labels.expanded_title.as_str())
                .font(theme::body(13.5, 600.0))
                .color(theme::notch::ink_primary())
                .truncate(),
        )
        .child(
            text(subtitle)
                .key(KEY_MUSIC_META_SUBTITLE)
                .font(theme::body(10.5, 500.0))
                .color(theme::notch::ink_secondary())
                .truncate(),
        )
        .child(source_row);

    let top_row = row()
        .w_full()
        .items_center()
        .gap(14.0)
        .child(artwork)
        .child(meta_col);

    // The label boxes grow with the longest format this track can display, and the track
    // shrinks by the same amount on both sides so the centered row never overlaps its labels.
    let label_width =
        media_time_label_width(SEEK_TIME_FONT_SIZE, track.duration_secs).max(SEEK_LABEL_WIDTH);
    let track_width = (PLAYER_CONTENT_WIDTH - 2.0 * label_width - 2.0 * SEEK_ROW_GAP).max(60.0);
    visuals.set_seek_track_width(track_width);

    // Interactive Live seek scrubber (120 Hz drag, zero view rebuilds, glacier progress).
    let seek_track = el()
        .key(KEY_MUSIC_SEEK_BAR)
        .w(track_width)
        .h(SEEK_HIT_HEIGHT)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut NotchShellState, drag: &mut Drag, tx: &mut Tx| {
            s.handle_music_scrub_drag(drag, tx);
        })
        // The row width is fixed, so a label-format change only moves/resizes this element.
        // Its layout callback keeps the native geometry in step when the track gives up width.
        .on_layout_tx(|s: &mut NotchShellState, rect: [f32; 4], tx| {
            s.set_media_time_track_layout(rect, tx);
        })
        .child(
            el().absolute(0.0, SEEK_TRACK_TOP)
                .w(track_width)
                .h(SEEK_TRACK_HEIGHT)
                .radius(1.0)
                .fill(theme::notch::surface_well()),
        )
        .child(
            el().key(KEY_MUSIC_SEEK_FILL)
                .absolute(0.0, 0.0)
                .radius(1.0)
                .fill(theme::notch::accent())
                .live_rect(&visuals.seek_fill_rect)
                .live_opacity(&visuals.seek_visual_opacity),
        )
        .child(
            el().key(KEY_MUSIC_SEEK_THUMB)
                .absolute(0.0, 0.0)
                .radius(SEEK_THUMB_SIZE * 0.5)
                .fill(theme::notch::accent())
                .live_rect(&visuals.seek_thumb_rect)
                .live_opacity(&visuals.seek_visual_opacity),
        );

    let elapsed_el = text("")
        .key(KEY_MUSIC_SEEK_ELAPSED)
        .live_text(&visuals.elapsed_label)
        .font(theme::number(9.5, 500.0))
        .color(theme::notch::ink_secondary())
        .w(label_width)
        .single_line()
        .live_opacity(&visuals.seek_visual_opacity);

    let duration_el = text("")
        .key(KEY_MUSIC_SEEK_DURATION)
        .live_text(&visuals.duration_label)
        .font(theme::number(9.5, 500.0))
        .color(theme::notch::ink_tertiary())
        .w(label_width)
        .align(rune::Align::End)
        .single_line()
        .live_opacity(&visuals.seek_visual_opacity);

    let scrubber_row = row()
        .w_full()
        .h(SEEK_HIT_HEIGHT)
        .items_center()
        .justify_between()
        .gap(SEEK_ROW_GAP)
        .child(elapsed_el)
        .child(seek_track)
        .child(duration_el)
        // The native layer follows this row's laid-out rect; the handler only moves native
        // values, so it never re-runs the memoized pane.
        .on_layout_tx(|s: &mut NotchShellState, rect: [f32; 4], tx| {
            s.set_media_time_scrubber_layout(rect, tx);
        });

    // Centered transport with one white play disc and plain secondary glyphs.
    let active_tint = theme::notch::accent();
    let muted_tint = theme::notch::ink_tertiary();

    // Spec #88 US25: shuffle/repeat render only when the source reported a real state.
    // Unknown (e.g. browser MediaRemote) controls are omitted, never dead clickable buttons.
    let shuffle_btn = track.shuffle.map(|shuffle| {
        transport_icon_button(
            KEY_MUSIC_BTN_SHUFFLE,
            &icons::SHUFFLE_ICON,
            12.0,
            if shuffle { active_tint } else { muted_tint },
            shuffle,
            MediaCommand::ToggleShuffle,
        )
    });

    let prev_btn = transport_icon_button(
        KEY_MUSIC_BTN_PREV,
        &icons::PREV_TRACK_ICON,
        13.0,
        theme::notch::ink_primary(),
        false,
        MediaCommand::PreviousTrack,
    );

    let play_pause_btn = el()
        .key(KEY_MUSIC_BTN_PLAY_PAUSE)
        .size(30.0, 30.0)
        .radius(15.0)
        .fill(theme::notch::ink_primary())
        .hover(theme::notch::ink_primary().alpha(0.86))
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
        .child(icons::icon(
            if playing {
                &icons::PAUSE_ICON
            } else {
                &icons::PLAY_ICON
            },
            13.0,
            theme::notch::canvas_bg(),
        ));

    let next_btn = transport_icon_button(
        KEY_MUSIC_BTN_NEXT,
        &icons::NEXT_TRACK_ICON,
        13.0,
        theme::notch::ink_primary(),
        false,
        MediaCommand::NextTrack,
    );

    let repeat_btn = track.repeat.map(|repeat| {
        let (repeat_icon, repeat_color, repeat_active) = match repeat {
            RepeatMode::Off => (&icons::REPEAT_ICON, muted_tint, false),
            RepeatMode::All => (&icons::REPEAT_ICON, active_tint, true),
            RepeatMode::One => (&icons::REPEAT_ONE_ICON, active_tint, true),
        };
        transport_icon_button(
            KEY_MUSIC_BTN_REPEAT,
            repeat_icon,
            12.0,
            repeat_color,
            repeat_active,
            MediaCommand::CycleRepeat,
        )
    });

    let mut transport_row = row()
        .w_full()
        .h(30.0)
        .items_center()
        .justify_center()
        .gap(14.0);
    if let Some(shuffle_btn) = shuffle_btn {
        transport_row = transport_row.child(shuffle_btn);
    }
    transport_row = transport_row
        .child(prev_btn)
        .child(play_pause_btn)
        .child(next_btn);
    if let Some(repeat_btn) = repeat_btn {
        transport_row = transport_row.child(repeat_btn);
    }
    let transport_row = transport_row;

    col()
        .w(MEDIA_PANE_WIDTH)
        .h_full()
        .min_w(0.0)
        .items_center()
        .justify_center()
        .child(
            col()
                .w(PLAYER_CONTENT_WIDTH)
                .h_full()
                .min_w(0.0)
                .justify_between()
                .gap(3.0)
                .child(top_row)
                .child(scrubber_row)
                .child(transport_row),
        )
}

fn transport_icon_button(
    key: &'static str,
    glyph: &'static rune::Icon,
    icon_size: f32,
    tint: Color,
    active_dot: bool,
    command: MediaCommand,
) -> El {
    let mut btn = col()
        .key(key)
        .size(24.0, 24.0)
        .radius(4.0)
        .hover(theme::notch::ink_primary().alpha(0.06))
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .center()
        .gap(1.0)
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
        .child(icons::icon(glyph, icon_size, tint));

    if active_dot {
        btn = btn.child(el().size(2.0, 2.0).radius(1.0).fill(tint));
    }
    btn
}

fn empty_player_pane() -> El {
    col()
        .w(MEDIA_PANE_WIDTH)
        .h_full()
        .min_w(0.0)
        .justify_center()
        .items_center()
        .gap(4.0)
        .child(
            row()
                .key(KEY_MUSIC_EMPTY_ROW)
                .items_center()
                .gap(6.0)
                .child(icons::icon(
                    &icons::MUSIC_NOTE_ICON,
                    13.0,
                    theme::notch::ink_secondary(),
                ))
                .child(
                    text("Now Playing")
                        .font(theme::heading(12.5, 600.0))
                        .color(theme::notch::ink_primary())
                        .single_line(),
                ),
        )
        .child(
            text("No active media session")
                .key(KEY_MUSIC_EMPTY_SUBTITLE)
                .font(theme::body(10.5, 400.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
}
