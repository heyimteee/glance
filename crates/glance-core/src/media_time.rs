//! Shared contract for the native elapsed/seek layer over the notch media card.
//!
//! The expanded Rune card is static while a track plays: a 1 Hz full Rune/Metal frame is
//! expensive (Apple Silicon's AGX scratch pool spikes to ~135 MB), and the old 15 s cadence made
//! the label jump. Instead the UI reads this module's pure frame from the #28 [`PlaybackClock`]
//! and hands it to a tiny native `CATextLayer`/`CALayer` overlay. Nothing here touches Metal,
//! AppKit or a timer: the caller schedules the next update from [`next_update_due`].
//!
//! The style is deliberately a plain data struct. `glance-ui` fills it from its theme tokens and
//! hands it across, so `glance-macos` never imports the theme and a future restyle only edits
//! the UI-side theme function.

use glance_design::tokens::{ColorRole, PAUSED_BAR_ALPHA, ThemeMode, TokenTable};

use crate::display::Rect;
use crate::media::{
    MediaTrack, PlaybackClock, PlaybackState, format_media_time, progress_fraction,
};

/// Native label/fill cadence while the clock is playing (`1 Hz`).
pub const NATIVE_MEDIA_TIME_TICK_SECS: f64 = 1.0;
/// Compact left-wing synth bars rendered natively by the window server.
pub const COMPACT_SYNTH_BARS: usize = 3;
/// Keyframes in one bar's looping Core Animation rhythm.
pub const COMPACT_SYNTH_KEYFRAMES: usize = 5;
/// Height of the compact synth column in points.
pub const COMPACT_SPECTRUM_HEIGHT: f32 = 13.0;
/// Resting compact bar heights while playback is paused.
pub const COMPACT_SYNTH_PAUSED_HEIGHTS: [f32; COMPACT_SYNTH_BARS] = [3.8, 5.2, 3.4];
/// Cadence that would be needed to keep a native layer moving during a drag (`4 Hz`).
///
/// The shipping path hides the native layer while the pointer drags and lets the existing
/// 120 Hz Rune `Live` seek preview take over, so this is only used by the planning helper and
/// its tests.
pub const NATIVE_MEDIA_TIME_SCRUB_TICK_SECS: f64 = 0.25;
/// Smallest delay the scheduler will arm, so a tick landing exactly on a whole second still
/// yields a real wake instead of a zero-length spin.
pub const NATIVE_MEDIA_TIME_MIN_DELAY_SECS: f64 = 0.05;
/// Guard added past each whole-second boundary so a floating-point `elapsed` a hair below the
/// boundary never schedules a second wake in the same second.
pub const NATIVE_MEDIA_TIME_BOUNDARY_GUARD_SECS: f64 = 0.002;
/// Slowest playback rate the native cadence divides by (`0.1×`).
pub const NATIVE_MEDIA_TIME_RATE_MIN: f64 = crate::media_clock::MIN_PLAYBACK_RATE;
/// Fastest playback rate the native cadence divides by (`8×`).
pub const NATIVE_MEDIA_TIME_RATE_MAX: f64 = crate::media_clock::MAX_PLAYBACK_RATE;
/// Settle delay before the single bounded track-end probe fires (`#183`).
///
/// At the exact end boundary a browser/MediaRemote source may not have
/// advanced to the next track yet; waiting this long once lets the rollover
/// land before the one guarded probe asks for Now Playing again. It is a
/// single one-shot delay, never a polling interval.
pub const TRACK_END_SETTLE_SECS: f64 = 0.75;

/// Clamps a provider playback rate into the one range shared by the clock, the label
/// schedule and the native compact tick.
///
/// Media seconds advance by this rate per wall second, so the delay to the next whole media
/// second is divided by it. Missing, paused (`0.0`) and non-finite rates fall back to `1×`
/// rather than arming an unbounded or zero-length timer.
pub use crate::media_clock::clamp_playback_rate;

/// Straight sRGB components in `0.0..=1.0` for `CGColor`/`CALayer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RgbaSrgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaSrgb {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Clamps every channel into the device color space's valid range.
    pub fn clamped(self) -> Self {
        Self {
            r: self.r.clamp(0.0, 1.0),
            g: self.g.clamp(0.0, 1.0),
            b: self.b.clamp(0.0, 1.0),
            a: self.a.clamp(0.0, 1.0),
        }
    }
}

/// Theme/font values for the native layer, filled by `glance-ui`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaTimeStyle {
    /// A CSS-like family name. Empty, `"System Font"` and `"system"` resolve to the macOS
    /// system UI font; any other name is tried first and falls back to the system font.
    pub font_family: String,
    pub font_size: f32,
    /// CSS-like weight (`400` regular, `500` medium, `600` semibold).
    pub font_weight: f32,
    pub elapsed_color: RgbaSrgb,
    pub duration_color: RgbaSrgb,
    pub fill_color: RgbaSrgb,
    pub thumb_color: RgbaSrgb,
    /// Height of the seek fill inside the interactive track (`3.0` pt in the current card).
    pub track_height: f32,
    /// Diameter of the native seek thumb (`8.0` pt in the current card).
    pub thumb_size: f32,
    /// Corner radius of the seek fill (`1.5` pt in the current card).
    pub corner_radius: f32,
}

/// Resolves a semantic token role for the notch's native media-time layers.
///
/// The notch palette is the dark token table; renderers convert the one shared table to their
/// colour space instead of keeping a second default palette in this module.
fn token_srgb(role: ColorRole) -> RgbaSrgb {
    let rgb = TokenTable::for_mode(ThemeMode::Dark).color(role);
    RgbaSrgb::new(
        f32::from(rgb.r) / 255.0,
        f32::from(rgb.g) / 255.0,
        f32::from(rgb.b) / 255.0,
        1.0,
    )
}

fn token_srgb_alpha(role: ColorRole, alpha: f32) -> RgbaSrgb {
    let mut color = token_srgb(role);
    color.a = alpha.clamp(0.0, 1.0);
    color
}

impl Default for MediaTimeStyle {
    fn default() -> Self {
        Self {
            font_family: String::from("System Font"),
            font_size: 9.5,
            font_weight: 500.0,
            elapsed_color: token_srgb(ColorRole::InkMuted),
            duration_color: token_srgb(ColorRole::InkSubtle),
            fill_color: token_srgb(ColorRole::Accent),
            thumb_color: token_srgb(ColorRole::Accent),
            track_height: 2.0,
            thumb_size: 6.0,
            corner_radius: 1.0,
        }
    }
}

/// Theme/font values for the compact left-wing native layer.
///
/// Kept separate from [`MediaTimeStyle`]: the compact pill uses 9 pt tabular numbers and three
/// synth bars, where the expanded card uses a 9.5 pt seek row with a fill and thumb.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactMediaTimeStyle {
    /// A CSS-like family name; empty, `"System Font"` and `"system"` resolve to the macOS
    /// system UI font.
    pub font_family: String,
    pub font_size: f32,
    /// CSS-like weight (`400` regular, `500` medium, `600` semibold).
    pub font_weight: f32,
    pub elapsed_color: RgbaSrgb,
    pub duration_color: RgbaSrgb,
    /// The `/` between the two values (tertiary ink, like the duration).
    pub slash_color: RgbaSrgb,
    /// Bar fill while playing (`accent`).
    pub bar_color: RgbaSrgb,
    /// Dimmed bar fill while paused or after the track ends.
    pub paused_bar_color: RgbaSrgb,
    pub bar_width: f32,
    pub bar_stride: f32,
    pub bar_height: f32,
    pub bar_corner_radius: f32,
}

impl Default for CompactMediaTimeStyle {
    fn default() -> Self {
        Self {
            font_family: String::from("System Font"),
            font_size: 9.0,
            font_weight: 500.0,
            elapsed_color: token_srgb(ColorRole::InkMuted),
            duration_color: token_srgb(ColorRole::InkSubtle),
            slash_color: token_srgb(ColorRole::InkSubtle),
            bar_color: token_srgb(ColorRole::Accent),
            paused_bar_color: token_srgb_alpha(ColorRole::InkSubtle, PAUSED_BAR_ALPHA),
            bar_width: 2.5,
            bar_stride: 4.5,
            bar_height: COMPACT_SPECTRUM_HEIGHT,
            bar_corner_radius: 1.25,
        }
    }
}

/// Pure positions of the compact left-wing pieces in overlay-window points (top-down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactMediaGeometry {
    /// The 3-bar synth column laid out by Rune.
    pub spectrum: Rect,
    /// The elapsed label box (reserved for the longest format, right-aligned text).
    pub elapsed: Rect,
    /// The `/` separator drawn by the native layer.
    pub slash: Option<Rect>,
    /// The duration label box when the track reports a usable duration.
    pub duration: Option<Rect>,
    /// The whole right-aligned time run (`elapsed` through `duration`).
    pub time: Rect,
    /// The compact clock font size chosen for this run.
    pub font_size: f32,
}

impl CompactMediaGeometry {
    pub fn from_pill_parts(spectrum: Rect, time: CompactTimeRowLayout) -> Self {
        Self {
            spectrum,
            elapsed: time.elapsed,
            slash: time.slash,
            duration: time.duration,
            time: time.cluster,
            font_size: time.font_size,
        }
    }

    /// Geometry for the minimal pill: the synth column only, no clock pieces.
    ///
    /// The native layer still receives a `ShowCompact` update (so the window-server synth
    /// animates), but `time_visible` is false and every time box has zero width. A zero-width
    /// box cannot paint a glyph, and the native frame stays exactly the spectrum rectangle.
    pub fn synth_only(spectrum: Rect) -> Self {
        let edge = Rect::new(
            spectrum.x + spectrum.width,
            spectrum.y,
            0.0,
            compact_time_line_height(COMPACT_TIME_FONT_SIZE),
        );
        Self {
            spectrum,
            elapsed: edge,
            slash: None,
            duration: None,
            time: edge,
            font_size: COMPACT_TIME_FONT_SIZE,
        }
    }

    /// One native view frame covering the bars and the whole time run, with no negative extent.
    pub fn native_frame(&self) -> Rect {
        let mut min_x = self.spectrum.x.min(self.time.x);
        let mut min_y = self.spectrum.y.min(self.time.y);
        let mut max_x = self
            .spectrum
            .x
            .max(self.time.x)
            .max(self.spectrum.x + self.spectrum.width.max(0.0))
            .max(self.time.x + self.time.width.max(0.0));
        let mut max_y = self
            .spectrum
            .y
            .max(self.time.y)
            .max(self.spectrum.y + self.spectrum.height.max(0.0))
            .max(self.time.y + self.time.height.max(0.0));
        if let Some(duration) = self.duration {
            min_x = min_x.min(duration.x);
            min_y = min_y.min(duration.y);
            max_x = max_x.max(duration.x + duration.width.max(0.0));
            max_y = max_y.max(duration.y + duration.height.max(0.0));
        }
        Rect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        )
    }
}

/// Keyframe times for one compact synth loop, evenly spanning `0.0..=1.0`.
///
/// One entry per [`COMPACT_SYNTH_KEYFRAMES`] value, shared by the native `CAKeyframeAnimation`
/// so the window-server rhythm cannot drift from the pure synth shape.
pub fn compact_synth_key_times() -> [f64; COMPACT_SYNTH_KEYFRAMES] {
    std::array::from_fn(|step| step as f64 / (COMPACT_SYNTH_KEYFRAMES - 1) as f64)
}

/// One bar's looping rhythm: keyframe scales for a `bar_height` column, and its wall duration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactSynthBar {
    pub duration_secs: f32,
    pub values: [f32; COMPACT_SYNTH_KEYFRAMES],
}

/// Native compact synth state seeded from the playing track.
///
/// `heights` is what a paused or Reduce Motion frame rests on; `bars` is the looping rhythm the
/// window server runs while playing. Everything here is pure data so the macOS layer only builds
/// a `CAKeyframeAnimation` from it and never computes a curve on the app thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactSynth {
    pub playing: bool,
    /// Whether the window server should animate. `false` for pause or Reduce Motion.
    pub animate: bool,
    pub seed: u64,
    pub heights: [f32; COMPACT_SYNTH_BARS],
    pub bars: [CompactSynthBar; COMPACT_SYNTH_BARS],
}

impl CompactSynth {
    /// Seeds a stable rhythm from `track_id` and the current play/motion state.
    ///
    /// The same track always produces the same seed and loop; a different track gets its own
    /// duration and keyframe order, so the compact pill has a recognisable per-track rhythm.
    pub fn for_track(track_id: &str, playing: bool, reduced_motion: bool) -> Self {
        let seed = fnv1a(track_id);
        let heights = if playing {
            compact_track_harmonic_heights(track_id)
        } else {
            COMPACT_SYNTH_PAUSED_HEIGHTS
        };
        let bars = std::array::from_fn(|bar| compact_synth_bar(seed, bar, heights[bar]));
        Self {
            playing,
            animate: playing && !reduced_motion,
            seed,
            heights,
            bars,
        }
    }
}

/// FNV-1a seed shared by the Rune waveform and the native synth.
pub(crate) fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Musical 3-bar equilibrium chord seeded by `track_id` (`5.0..=11.5 pt`).
///
/// Shared by the Rune fallback waveform and [`CompactSynth`] so the native bars and the
/// headless scene agree on a track's chord.
pub fn compact_track_harmonic_heights(track_id: &str) -> [f32; COMPACT_SYNTH_BARS] {
    if track_id.is_empty() {
        return [6.5, 11.0, 5.5];
    }
    let hash = fnv1a(track_id);
    let ranges: [(f32, f32); COMPACT_SYNTH_BARS] = [(5.0, 8.0), (8.5, 11.5), (6.5, 9.5)];
    std::array::from_fn(|i| {
        let byte = ((hash >> (i * 8)) & 0xFF) as f32 / 255.0;
        let (lo, hi) = ranges[i];
        lo + (hi - lo) * byte
    })
}

fn compact_synth_bar(seed: u64, bar: usize, height: f32) -> CompactSynthBar {
    let base = (height / COMPACT_SPECTRUM_HEIGHT).clamp(0.15, 1.0);
    let low = (base * 0.55).max(0.15);
    let high = (base * 1.12).min(1.0);
    let pattern = [
        (base * 0.72).clamp(low, high),
        high,
        low,
        (base * 1.02).clamp(low, high),
        (base * 0.86).clamp(low, high),
    ];
    let phase = ((seed >> (bar * 8)) & 0xFF) as usize % COMPACT_SYNTH_KEYFRAMES;
    let mut values = std::array::from_fn(|i| pattern[(i + phase) % COMPACT_SYNTH_KEYFRAMES]);
    // Close the loop: the last keyframe returns to the first, so the repeating animation never
    // snaps when the window server wraps it.
    values[COMPACT_SYNTH_KEYFRAMES - 1] = values[0];
    let duration_byte = ((seed >> (bar * 8 + 7)) & 0xFF) as f32 / 255.0;
    CompactSynthBar {
        duration_secs: 1.15 + duration_byte * 0.75,
        values,
    }
}

/// Pure positions of the native layer pieces in overlay-window points (top-down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaTimeGeometry {
    /// The whole elapsed/seek/duration row; the native view's frame.
    pub scrubber: Rect,
    /// The fillable seek track inside `scrubber` (no hit padding).
    pub track: Rect,
    /// The elapsed label box (left of the seek track).
    pub elapsed: Rect,
    /// The duration label box (right of the seek track).
    pub duration: Rect,
}

impl MediaTimeGeometry {
    /// Derives label and track boxes from the laid-out scrubber row.
    ///
    /// The Rune row uses `justify_between` with a fixed label width, a fixed track width and two
    /// equal gaps, so the row rect plus those widths determine every native box exactly.
    pub fn from_scrubber_row(
        row: Rect,
        track_width: f32,
        label_width: f32,
        track_height: f32,
    ) -> Self {
        let width = row.width.max(0.0);
        let height = row.height.max(0.0);
        let label_w = label_width.clamp(0.0, width * 0.5);
        let track_w = track_width.clamp(0.0, (width - 2.0 * label_w).max(0.0));
        let gap = ((width - 2.0 * label_w - track_w) * 0.5).max(0.0);
        let track_x = row.x + label_w + gap;
        let track_h = track_height.clamp(0.0, height);
        Self {
            scrubber: Rect::new(row.x, row.y, width, height),
            track: Rect::new(track_x, row.y + (height - track_h) * 0.5, track_w, track_h),
            elapsed: Rect::new(row.x, row.y, label_w, height),
            duration: Rect::new(row.x + width - label_w, row.y, label_w, height),
        }
    }
}

/// The label shown when a position or duration is unknown; never a fabricated `0:00`.
pub const UNKNOWN_MEDIA_TIME_TEXT: &str = "–:––";

/// Font size of the expanded seek row's time labels.
pub const SEEK_TIME_FONT_SIZE: f32 = 9.5;
/// Font size of the compact pill's time labels for `m:ss`.
pub const COMPACT_TIME_FONT_SIZE: f32 = 9.0;
/// The compact labels shrink for `h:mm:ss` rather than clipping; this is the floor.
pub const COMPACT_TIME_MIN_FONT_SIZE: f32 = 7.0;
/// Smallest compact/expanded label box, wide enough for `m:ss` and `–:––`.
pub const MIN_TIME_LABEL_WIDTH: f32 = 30.0;
/// Horizontal space reserved for the compact `/` separator.
pub const COMPACT_TIME_SLASH_WIDTH: f32 = 3.0;
/// Gap between compact time pieces.
pub const COMPACT_TIME_ROW_GAP: f32 = 2.0;
/// Minimum clear space between the compact spectrum bars and the time cluster.
pub const COMPACT_TIME_MIN_SPACER: f32 = 1.0;

/// Horizontal padding a measured time string adds for font substitution and fractional
/// backing-scale rounding. Glyph advances themselves are exact em sums.
pub const MEDIA_TIME_BOX_MARGIN: f32 = 1.5;

/// Sum of the tabular advances of `text` in em units (no safety margin).
///
/// Calibrated against the system font's `tnum` advances (SF Pro medium): digit `0.664 em`,
/// colon `0.334 em` (also the compact `/`), en dash `0.618 em`. Unknown characters keep a
/// neutral `0.5 em` so a malformed label cannot measure as zero.
pub fn media_time_em_width(text: &str) -> f32 {
    text.chars()
        .map(|character| match character {
            '0'..='9' => 0.664,
            ':' | '/' => 0.334,
            '–' => 0.618,
            _ => 0.5,
        })
        .sum()
}

/// Horizontal cell `[start, end]` (in points, in the label frame's coordinate space) occupied
/// by the first `':'` of a compact time label.
///
/// This is the same tabular advance model the native glyph slots and the duration `CATextLayer`
/// use: the elapsed run is right-aligned in its reserved box, the duration run is left-aligned
/// at its frame. The hidden compact-time probe clips captured ink to this cell so it can compare
/// the elapsed colon's vertical ink centre against the duration colon's own, instead of the
/// digit-dominated whole-label ink boxes. `None` when the text has no colon or the font size is
/// not a positive finite value.
pub fn compact_first_colon_cell(
    text: &str,
    font_size: f32,
    frame_x: f32,
    frame_width: f32,
    right_aligned: bool,
) -> Option<(f32, f32)> {
    if !font_size.is_finite()
        || font_size <= 0.0
        || !frame_x.is_finite()
        || !frame_width.is_finite()
    {
        return None;
    }
    let colon = text.find(':')?;
    let total = font_size * media_time_em_width(text);
    let run_start = if right_aligned {
        frame_x + (frame_width - total).max(0.0)
    } else {
        frame_x
    };
    let start = run_start + font_size * media_time_em_width(&text[..colon]);
    let end = start + font_size * media_time_em_width(":");
    Some((start, end))
}

/// Width of a tabular-digit time string at `font_size`, including [`MEDIA_TIME_BOX_MARGIN`].
pub fn media_time_text_width(text: &str, font_size: f32) -> f32 {
    font_size * media_time_em_width(text) + MEDIA_TIME_BOX_MARGIN
}

/// Label-box width that always fits the longest time text this track can display.
///
/// The duration sets the longest format (`m:ss` below an hour, `h:mm:ss` above it), and the
/// unknown-position text is measured too so `–:––` never clips. Boxes never shrink below
/// [`MIN_TIME_LABEL_WIDTH`], which keeps the short-track layout unchanged. Whole-point
/// rounding keeps neighbouring boxes pixel-aligned.
pub fn media_time_label_width(font_size: f32, duration_secs: f64) -> f32 {
    media_time_reserved_label_width(font_size, duration_secs).ceil()
}

/// Unrounded reserved label width: the largest time text this track can display.
///
/// The compact pill's adjacent run needs the exact width so its gaps stay equal; the expanded
/// seek row rounds up through [`media_time_label_width`].
pub fn media_time_reserved_label_width(font_size: f32, duration_secs: f64) -> f32 {
    let duration =
        media_time_text_width(&crate::media::format_media_time(duration_secs), font_size);
    let unknown = media_time_text_width(UNKNOWN_MEDIA_TIME_TEXT, font_size);
    duration.max(unknown).max(MIN_TIME_LABEL_WIDTH)
}

/// Compact `(font_size, label_width)` for the available label column.
///
/// Both labels and the `/` must fit beside the spectrum bars. Instead of clipping, the compact
/// clock shrinks from 9 pt toward [`COMPACT_TIME_MIN_FONT_SIZE`]; the returned width is the
/// box the text needs at that size, capped by `available_label_width` so the box cannot collide
/// with the bars or the hardware notch.
pub fn compact_time_font_and_width(available_label_width: f32, duration_secs: f64) -> (f32, f32) {
    let max_width = available_label_width.max(1.0);
    let required_at_full = media_time_label_width(COMPACT_TIME_FONT_SIZE, duration_secs);
    let font = (COMPACT_TIME_FONT_SIZE * (max_width / required_at_full))
        .clamp(COMPACT_TIME_MIN_FONT_SIZE, COMPACT_TIME_FONT_SIZE);
    let width = media_time_label_width(font, duration_secs).min(max_width);
    (font, width)
}

/// The compact cluster width available beside the spectrum bars.
///
/// The bars sit `COMPACT_TIME_MIN_SPACER` clear of the right-aligned time run; the whole run
/// (elapsed, slash and duration) must fit inside this width.
pub fn compact_time_available_width(content_width: f32, spectrum_width: f32) -> f32 {
    (content_width - spectrum_width - COMPACT_TIME_MIN_SPACER).max(0.0)
}

/// The compact label width available for one side of the `/` at a given wing content width.
pub fn compact_time_available_label_width(content_width: f32, spectrum_width: f32) -> f32 {
    let reserved = COMPACT_TIME_SLASH_WIDTH + 2.0 * COMPACT_TIME_ROW_GAP;
    ((compact_time_available_width(content_width, spectrum_width) - reserved) * 0.5).max(0.0)
}

/// Inverse of [`compact_time_font_and_width`] from an already-laid-out compact label box.
pub fn compact_time_font_for_width(label_width: f32, duration_secs: f64) -> f32 {
    let label_width = label_width.max(1.0);
    let required_at_full = media_time_label_width(COMPACT_TIME_FONT_SIZE, duration_secs);
    (COMPACT_TIME_FONT_SIZE * (label_width / required_at_full))
        .clamp(COMPACT_TIME_MIN_FONT_SIZE, COMPACT_TIME_FONT_SIZE)
}

/// Vertical line box shared by every compact clock piece.
///
/// The native layer renders elapsed digits into a bitmap of this height and places the live
/// `/` and duration `CATextLayer`s at the same height. `1.4x` the font is the `CATextLayer`
/// line box the glyph renderer already used; rounding up to a whole point keeps the `2x`
/// backing bitmap an exact integer pixel count, so the bitmap's `kCAGravityResize` mapping is
/// 1:1 and the elapsed glyphs cannot sit a fraction of a point above the slash (#154-2).
pub fn compact_time_line_height(font_size: f32) -> f32 {
    (font_size.max(0.0) * 1.4).ceil()
}

/// One compact time row, laid out by the **right-aligned adjacent run** rule.
///
/// The expanded card reads `33:34 / 1:00:09` with its three pieces adjacent. The compact row
/// keeps that reading with one owner: a reserved-width elapsed box (right-aligned inside it,
/// so its text always ends at the box's right edge), a fixed slash box, and a duration box
/// that hugs its text. The run's right edge is the wing inset. Nothing about the row depends
/// on the Rune label boxes a second owner would also draw (#154).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactTimeRowLayout {
    /// The compact clock's font size, between [`COMPACT_TIME_MIN_FONT_SIZE`] and
    /// [`COMPACT_TIME_FONT_SIZE`].
    pub font_size: f32,
    /// The elapsed box. Its width reserves the longest format this track can display and its
    /// text is right-aligned, so the digits end at the box's right edge without moving the slash.
    pub elapsed: Rect,
    /// The `/` separator when the duration is known.
    pub slash: Option<Rect>,
    /// The duration box, hugging its formatted text, when the duration is known.
    pub duration: Option<Rect>,
    /// The whole run, right-aligned to the requested edge.
    pub cluster: Rect,
}

/// Lays the compact elapsed/slash/duration row out as one right-aligned adjacent run.
///
/// `right_x` is the wing's time edge (12 pt before the centred camera housing);
/// `available_width` is the clear width between the spectrum column and that edge minus the
/// minimum spacer. The font shrinks toward [`COMPACT_TIME_MIN_FONT_SIZE`] until the longest
/// format this track can display (`m:ss` or `h:mm:ss`, plus [`UNKNOWN_MEDIA_TIME_TEXT`]) fits.
/// At the floor the boxes keep the full measured text width, so a glyph is never clipped even
/// when the wing is narrower than the reference 14-inch layout.
///
/// The caller's `top_y`/`height` only locate a vertical centre: Rune's transient time-cluster
/// box may be taller or shorter than the rendered line, so the row always takes
/// [`compact_time_line_height`] and sits on that box's centre. A track change can therefore
/// never move the baseline off the synth bars (#154-2, #154-3).
pub fn compact_time_row_layout(
    right_x: f32,
    top_y: f32,
    box_height: f32,
    elapsed_text: &str,
    duration_text: Option<&str>,
    duration_secs: f64,
    available_width: f32,
) -> CompactTimeRowLayout {
    let available = available_width.max(1.0);
    let box_height = box_height.max(0.0);
    let duration_text = duration_text.map(str::trim).filter(|text| !text.is_empty());
    let font_size = match duration_text {
        None => compact_time_font_and_width(available, duration_secs).0,
        Some(text) => compact_time_row_font(available, text, duration_secs),
    };
    let height = compact_time_line_height(font_size);
    let top_y = top_y + (box_height - height) * 0.5;
    // The reserved box must fit this tick's elapsed text too (an unknown placeholder, or a
    // provider that briefly reports elapsed longer than its duration).
    let elapsed_width = media_time_reserved_label_width(font_size, duration_secs)
        .max(media_time_text_width(elapsed_text, font_size));
    let duration_width = duration_text.map(|text| media_time_text_width(text, font_size));
    let fixed = if duration_width.is_some() {
        COMPACT_TIME_SLASH_WIDTH + 2.0 * COMPACT_TIME_ROW_GAP
    } else {
        0.0
    };
    let cluster_width = elapsed_width + fixed + duration_width.unwrap_or(0.0);
    let left = right_x - cluster_width;
    let cluster = Rect::new(left, top_y, cluster_width, height);
    let elapsed = Rect::new(left, top_y, elapsed_width, height);
    let (slash, duration) = match duration_width {
        Some(width) => {
            let slash_x = left + elapsed_width + COMPACT_TIME_ROW_GAP;
            let duration_x = slash_x + COMPACT_TIME_SLASH_WIDTH + COMPACT_TIME_ROW_GAP;
            (
                Some(Rect::new(slash_x, top_y, COMPACT_TIME_SLASH_WIDTH, height)),
                Some(Rect::new(duration_x, top_y, width, height)),
            )
        }
        None => (None, None),
    };
    CompactTimeRowLayout {
        font_size,
        elapsed,
        slash,
        duration,
        cluster,
    }
}

/// Font size at which the whole adjacent run fits `available_width`, or the floor.
///
/// The two boxes contribute their em advances plus the fixed box margins, the slash box and
/// both gaps. Solving the linear form directly (rather than stepping sizes) keeps the rule
/// exact: at the reference 14-inch wing an `h:mm:ss` duration lands at ~8.2 pt and the
/// ten-hour six-digit format at ~7.0 pt, both without clipping.
fn compact_time_row_font(available_width: f32, duration_text: &str, duration_secs: f64) -> f32 {
    let full_width = media_time_reserved_label_width(COMPACT_TIME_FONT_SIZE, duration_secs)
        + media_time_text_width(duration_text, COMPACT_TIME_FONT_SIZE)
        + COMPACT_TIME_SLASH_WIDTH
        + 2.0 * COMPACT_TIME_ROW_GAP;
    if full_width <= available_width {
        return COMPACT_TIME_FONT_SIZE;
    }
    let label_em =
        media_time_em_width(duration_text).max(media_time_em_width(UNKNOWN_MEDIA_TIME_TEXT));
    let duration_em = media_time_em_width(duration_text);
    let glyph_em = label_em + duration_em;
    if glyph_em <= f32::EPSILON {
        return COMPACT_TIME_FONT_SIZE;
    }
    let fixed = COMPACT_TIME_SLASH_WIDTH + 2.0 * COMPACT_TIME_ROW_GAP + 2.0 * MEDIA_TIME_BOX_MARGIN;
    ((available_width - fixed) / glyph_em).clamp(COMPACT_TIME_MIN_FONT_SIZE, COMPACT_TIME_FONT_SIZE)
}

/// One displayed native frame: formatted labels plus the raw clock values and progress.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaTimeFrame {
    pub elapsed_secs: f64,
    pub duration_secs: f64,
    pub progress: f32,
    /// Whether `elapsed_secs` came from a real position anchor.
    ///
    /// A metadata-only track with no clock anchor has no trustworthy origin, so the elapsed
    /// label must read [`UNKNOWN_MEDIA_TIME_TEXT`] and the seek fill must stay empty instead
    /// of rendering a fabricated `0:00`.
    pub elapsed_known: bool,
    /// Whether the provider supplied a real, positive duration.
    ///
    /// Live streams, podcast feeds and browser items can omit it; the duration label must
    /// read [`UNKNOWN_MEDIA_TIME_TEXT`] rather than a fabricated `0:00`.
    pub duration_known: bool,
    pub elapsed_text: String,
    pub duration_text: String,
    pub playing: bool,
    /// Media seconds per wall second, clamped by the clock for label scheduling.
    pub playback_rate: f64,
}

impl MediaTimeFrame {
    /// Reads the single monotonic clock at `now_secs`.
    ///
    /// A live clock wins; otherwise a track that carries a real measured position is advanced
    /// from it. When neither has a position anchor, the frame reports an unknown elapsed time
    /// rather than showing a fabricated `0:00`. The duration is independent of that anchor and
    /// stays visible whenever the provider reported one.
    pub fn at(track: &MediaTrack, clock: &PlaybackClock, now_secs: f64) -> Self {
        let (elapsed, elapsed_known) = if clock.is_active() {
            if clock.position_known() {
                (clock.elapsed_at(now_secs), true)
            } else {
                (0.0, false)
            }
        } else if track.position_known {
            (track.estimated_position_at(now_secs), true)
        } else {
            (0.0, false)
        };
        let clock_duration = clock.duration_secs();
        let duration = if track.duration_secs.is_finite() && track.duration_secs > 0.0 {
            track.duration_secs
        } else if clock_duration.is_finite() && clock_duration > 0.0 {
            clock_duration
        } else {
            0.0
        };
        let duration_known = duration > 0.0;
        // A known duration bounds the label even when the clock that supplied
        // the position carried no duration of its own (#183: `3:53 / 3:22`).
        let elapsed = if elapsed_known {
            clamp_elapsed_to_duration(elapsed, duration)
        } else {
            elapsed
        };
        Self {
            elapsed_secs: elapsed,
            duration_secs: duration,
            progress: if elapsed_known {
                progress_fraction(elapsed, duration)
            } else {
                0.0
            },
            elapsed_known,
            duration_known,
            elapsed_text: if elapsed_known {
                format_media_time(elapsed)
            } else {
                String::from(UNKNOWN_MEDIA_TIME_TEXT)
            },
            duration_text: if duration_known {
                format_media_time(duration)
            } else {
                String::from(UNKNOWN_MEDIA_TIME_TEXT)
            },
            playing: track.playback_state == PlaybackState::Playing,
            playback_rate: track.playback_rate,
        }
    }
}

/// One update handed to the native overlay sink.
///
/// `Show` intentionally carries the full frame by value: it is produced at most once per whole
/// second, and boxing it would add an allocation to each tick for no benefit.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum MediaTimeUpdate {
    Show {
        style: MediaTimeStyle,
        geometry: MediaTimeGeometry,
        frame: MediaTimeFrame,
    },
    /// The compact left wing: native elapsed/duration labels plus the window-server synth.
    ///
    /// `time_visible` is false in the minimal layout: the native layer keeps animating the
    /// three synth bars but hides every clock piece and arms no label timer.
    ///
    /// `opacity` is `1.0` in steady state; during the compact -> expanded crossfade it carries
    /// the shared fade value so the native timer/synth fade in place in sync with the Rune
    /// wings instead of snapping off. Geometry never changes with opacity.
    ShowCompact {
        style: CompactMediaTimeStyle,
        geometry: CompactMediaGeometry,
        frame: MediaTimeFrame,
        synth: CompactSynth,
        time_visible: bool,
        opacity: f32,
    },
    Hide,
}

/// Sink installed by the app; returns whether the native layer accepted the update (and is
/// therefore covering the Rune labels/fill). A `false` return keeps the Rune `Live` fallback
/// visible, so headless scenes and a failed native install never show a blank seek row.
pub type MediaTimeSink = std::sync::Arc<dyn Fn(MediaTimeUpdate) -> bool + Send + Sync>;

/// Next whole-second boundary of the displayed position in wall time, or a `4 Hz` tick while
/// scrubbing.
///
/// Media seconds advance `playback_rate` times faster (or slower) than wall seconds, so the
/// delay to the next whole media second is divided by the rate: `2×` arms a ~0.5 s tick and
/// `0.5×` arms a ~2 s tick. Without that division a `2×` label skips every other second while
/// a `0.5×` label wakes twice for an unchanged second. Whole-second scheduling still means
/// every wake lands exactly when the label must change. Paused or stopped playback returns
/// `None`: no timer is armed.
pub fn next_update_due(
    now_secs: f64,
    elapsed_secs: f64,
    playing: bool,
    scrubbing: bool,
    playback_rate: f64,
) -> Option<f64> {
    if !now_secs.is_finite() {
        return None;
    }
    if scrubbing {
        return Some(now_secs + NATIVE_MEDIA_TIME_SCRUB_TICK_SECS);
    }
    if !playing {
        return None;
    }
    let position = if elapsed_secs.is_finite() {
        elapsed_secs.max(0.0)
    } else {
        0.0
    };
    let fraction = position - position.floor();
    let media_delay = (1.0 - fraction).max(0.0);
    let wall_delay = media_delay / clamp_playback_rate(playback_rate);
    let delay = wall_delay + NATIVE_MEDIA_TIME_BOUNDARY_GUARD_SECS;
    Some(now_secs + delay.max(NATIVE_MEDIA_TIME_MIN_DELAY_SECS))
}

/// Clamps an elapsed position into `0.0..=duration_secs` for a known duration.
///
/// A live stream or unknown duration (`duration_secs <= 0.0`, negative or
/// non-finite) passes the position through unchanged apart from the `0.0`
/// floor; a non-finite position reads as `0.0` rather than poisoning labels.
pub fn clamp_elapsed_to_duration(elapsed_secs: f64, duration_secs: f64) -> f64 {
    if !elapsed_secs.is_finite() {
        return 0.0;
    }
    let base = elapsed_secs.max(0.0);
    if duration_secs.is_finite() && duration_secs > 0.0 {
        base.min(duration_secs)
    } else {
        base
    }
}

/// Wall delay to the next compact label boundary, or `None` when the clock is paused, has
/// no trustworthy position, or has reached a known duration.
///
/// The compact native view arms exactly one one-shot timer with it. At or past
/// `duration_secs` (when the duration is known) ticking stops cleanly — no
/// wasted wakes past track end (#183). Live streams with an unknown duration
/// keep ticking. The wake before the end is capped at the remaining wall time
/// so it lands on the end boundary instead of overshooting into the next track.
pub fn next_compact_tick(
    elapsed_secs: f64,
    duration_secs: f64,
    elapsed_known: bool,
    playing: bool,
    playback_rate: f64,
) -> Option<f64> {
    if !elapsed_known || !elapsed_secs.is_finite() {
        return None;
    }
    let known_duration = duration_secs.is_finite() && duration_secs > 0.0;
    if known_duration && elapsed_secs >= duration_secs {
        return None;
    }
    let due = next_update_due(0.0, elapsed_secs, playing, false, playback_rate)?;
    if !known_duration {
        return Some(due);
    }
    let remaining = (duration_secs - elapsed_secs) / clamp_playback_rate(playback_rate)
        + NATIVE_MEDIA_TIME_BOUNDARY_GUARD_SECS;
    Some(due.min(remaining.max(NATIVE_MEDIA_TIME_MIN_DELAY_SECS)))
}

/// One-shot guard for the bounded track-end probe (#183).
///
/// When a playing track with a known duration reaches its end, the native
/// layer asks once for a fresh Now Playing probe so a browser/MediaRemote
/// rollover refreshes without waiting for hover. The guard keys that single
/// shot on `(track seed, duration)`: if the source never advances, the same
/// key never fires again — zero polling loops and zero repeated wakes. Seeing
/// the same track below its end again (seek back, replay) re-arms it. Paused,
/// unknown-position and live/unknown-duration observations never fire and
/// never consume the shot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackEndProbeGuard {
    fired_key: Option<u64>,
}

impl TrackEndProbeGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets any fired probe, e.g. when the compact wing hides.
    pub fn reset(&mut self) {
        self.fired_key = None;
    }

    /// Whether this observation should fire the single track-end probe.
    ///
    /// `track_seed` is any stable per-track identity (the synth seed derived
    /// from the track id is the native layer's); the duration joins it so the
    /// same track reporting a new duration is a new end.
    pub fn observe(
        &mut self,
        track_seed: u64,
        elapsed_secs: f64,
        duration_secs: f64,
        elapsed_known: bool,
        playing: bool,
    ) -> bool {
        if !playing || !elapsed_known || !elapsed_secs.is_finite() {
            return false;
        }
        if !(duration_secs.is_finite() && duration_secs > 0.0) {
            return false;
        }
        let key = track_seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ duration_secs.to_bits();
        if elapsed_secs < duration_secs {
            if self.fired_key == Some(key) {
                self.fired_key = None;
            }
            return false;
        }
        if self.fired_key == Some(key) {
            return false;
        }
        self.fired_key = Some(key);
        true
    }
}

/// The whole-second boundary this frame's elapsed time is heading for, for tests and probes.
pub fn next_label_second(elapsed_secs: f64) -> u64 {
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 {
        return 0;
    }
    elapsed_secs.floor() as u64 + 1
}
