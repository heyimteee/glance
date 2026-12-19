//! Single-draw-call concave dynamic notch shell built on Rune's native Metal backend.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
use glance_core::calendar::{CalendarAuthStatus, CalendarWeekSnapshot};
use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::{DisplayGeometry, NotchDimensions, NotchGeometry, Rect};
use glance_core::drop::{DropLayout, DropTarget, DropZone};
use glance_core::effect::{Attempt, Effects};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{DecodedArtwork, MediaCommand, MediaIdentity, MediaTrack};
use glance_core::media_time::{
    CompactMediaGeometry, CompactMediaTimeStyle, CompactSynth, MediaTimeFrame, MediaTimeGeometry,
    MediaTimeSink, MediaTimeStyle, MediaTimeUpdate, next_update_due,
};
use glance_core::motion::MotionSpec;
use glance_core::platform::{PlatformCommand, PlatformEvent, TimerKind, TrayAction};
use glance_core::presentation::ShellPresentation;
use glance_core::share::{ActiveShareSession, ShareOutcome};
use glance_core::shelf::{ShelfEntry, ThumbnailImage};
use glance_core::telemetry::set_shelf_thumbnail_bytes;
use glance_core::wake::{WakeStage, WakeTrace};
use rune::{
    Cursor, Cx, Drag, El, Key, KeyEvent, Pixels, Transition, Tx, col, el, hairline, row, spacer,
    text,
};

use crate::music::{
    MusicLiveVisuals, PLAYER_CONTENT_WIDTH, SEEK_LABEL_WIDTH, SEEK_ROW_GAP, SPECTRUM_TICK_SECS,
};
use crate::{battery, calendar_strip, icons, music, shelf, theme};
use glance_core::media_time::{
    COMPACT_TIME_MIN_SPACER, SEEK_TIME_FONT_SIZE, compact_time_line_height,
    compact_time_row_layout, media_time_label_width,
};

pub const KEY_NOTCH_ROOT: &str = "notch-root";
pub const KEY_NOTCH_SILHOUETTE: &str = "notch-silhouette";
pub const KEY_NOTCH_SHOULDER_LEFT: &str = "notch-shoulder-left";
pub const KEY_NOTCH_CORE: &str = "notch-core";
pub const KEY_NOTCH_SHOULDER_RIGHT: &str = "notch-shoulder-right";
pub const KEY_NOTCH_HEADER: &str = "notch-header";
pub const KEY_NOTCH_CONTENT: &str = "notch-content";
/// The one 1 px vertical hairline between Media and Calendar.
pub const KEY_NOTCH_PANE_DIVIDER: &str = "notch-pane-divider";
/// The expanded body's fixed-size frame, centered in the growing/shrinking shell and clipped
/// to it so the content never spills or slides sideways.
pub const KEY_NOTCH_EXPANDED_BODY: &str = "notch-expanded-body";
/// The compact wings pinned at their exact steady rect during the compact<->expanded
/// crossfade, outside the flexing core so they fade in place with zero horizontal shift.
pub const KEY_NOTCH_COMPACT_FADE_OVERLAY: &str = "notch-compact-fade-overlay";
pub const KEY_NOTCH_DROP_READY_RIM: &str = "notch-drop-ready-rim";
pub const KEY_NOTCH_SETTINGS_BTN: &str = "notch-settings-btn";
/// The one matched Home/Shelf underline that flies between the two tab slots.
pub const KEY_TAB_ACTIVE_UNDERLINE: &str = "tab-active-underline";

type CommandSink = Arc<dyn Fn(PlatformCommand) + Send + Sync>;

#[derive(Clone, Copy, Debug)]
struct PendingTimer {
    attempt: Attempt,
    due: f64,
}

fn current_unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// UI-layer adapter binding [`NotchMachine`] to Rune's event loop (`Tx::wake_at` + `poll`)
/// and forwarding overlay commands across the `PlatformBridge` seam.
pub struct NotchShellState {
    machine: NotchMachine,
    hover_enter: Option<PendingTimer>,
    synthetic_hover: Option<PendingTimer>,
    hover_leave: Option<PendingTimer>,
    deep_dormant: Option<PendingTimer>,
    gpu_release: Option<PendingTimer>,
    calendar_midnight: Option<PendingTimer>,
    media_pause_grace: Option<PendingTimer>,
    battery_alert_dismiss: Option<PendingTimer>,
    preview_toggle: Option<PendingTimer>,
    calendar_now_epoch_secs: i64,
    /// Bounded GPU `Pixels` handles mirrored 1-to-1 with `machine.shelf().thumbnails`
    /// (`<= 16` entries, flushed 100% on `TrimEphemeralCaches` / `DeepDormant`).
    shelf_pixels: HashMap<String, Pixels>,
    /// Reusable `Pixels` handle pool (`<= 16` trimmed `1×1` handles) so repeated Shelf opens and
    /// DeepDormant trims reuse the exact same `ImageAtlas` slots in-place without growing page 0.
    shelf_pixel_pool: Vec<Pixels>,
    music_visuals: MusicLiveVisuals,
    next_spectrum_due: Option<f64>,
    /// 1 Hz native elapsed/seek wake while the expanded media pane is visible and playing.
    next_media_time_due: Option<f64>,
    native_media_time_sink: Option<MediaTimeSink>,
    native_media_time_style: MediaTimeStyle,
    native_media_time_geometry: Option<MediaTimeGeometry>,
    native_media_time_active: bool,
    native_media_time_last: Option<MediaTimeUpdate>,
    /// Compact left-wing native layer: theme style, laid-out parts and ownership.
    native_compact_style: CompactMediaTimeStyle,
    native_compact_spectrum: Option<Rect>,
    /// The Rune time cluster's laid-out box; its right edge anchors the native run.
    native_compact_time: Option<Rect>,
    native_compact_active: bool,
    /// Two-frame shell presentation: previous geometry first, then the unified grow spring.
    presentation: ShellPresentation,
    /// Every `view` pass that Rune builds (commits only: updates are latched, not rendered).
    /// The priming gate reads this to prove `from` was actually rendered before retargeting.
    frames_built: Cell<u64>,
    /// `frames_built` at `begin_expand`; a later count is the rendered priming frame.
    prime_frame_mark: u64,
    /// Last Reduce Motion value observed by `view`; read by dispatch/collapse/spectrum paths.
    reduced_motion: Cell<bool>,
    /// Last timeline instant observed by `poll`/`dispatch`/`on_layout_tx`; `view` reads it to
    /// place the compact<->expanded crossfade (the `Cx` passed to `view` carries no clock).
    last_now: Cell<f64>,
    /// Collapse commands held until the shell has shrunk into its target shape.
    deferred_collapse: Vec<PlatformCommand>,
    /// Closed shell held for one settled frame before an explicit park hides the overlay.
    park_settle_frames: u8,
    park_settle_dims: Option<glance_core::display::NotchDimensions>,
    /// Number of one-shot deadlines that have fired (live parity/stress evidence).
    timer_fires: u64,
    /// Bounded enter → prewarm → surface → first frame → content → settled evidence.
    wake_trace: WakeTrace,
    /// `GLANCE_WAKE_TRACE` opts into one diagnostics line per settled wake.
    wake_trace_logging: bool,
    command_sink: Option<CommandSink>,
}

impl NotchShellState {
    pub fn new(config: NotchConfig, geometry: NotchGeometry) -> Self {
        let mut state = Self {
            machine: NotchMachine::with_geometry(config, geometry),
            hover_enter: None,
            synthetic_hover: None,
            hover_leave: None,
            deep_dormant: None,
            gpu_release: None,
            calendar_midnight: None,
            media_pause_grace: None,
            battery_alert_dismiss: None,
            preview_toggle: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            shelf_pixels: HashMap::new(),
            shelf_pixel_pool: Vec::new(),
            music_visuals: MusicLiveVisuals::new(),
            next_spectrum_due: None,
            next_media_time_due: None,
            native_media_time_sink: None,
            native_media_time_style: theme::media_time_style(),
            native_media_time_geometry: None,
            native_media_time_active: false,
            native_media_time_last: None,
            native_compact_style: theme::compact_media_time_style(),
            native_compact_spectrum: None,
            native_compact_time: None,
            native_compact_active: false,
            presentation: ShellPresentation::default(),
            frames_built: Cell::new(0),
            prime_frame_mark: 0,
            reduced_motion: Cell::new(false),
            last_now: Cell::new(0.0),
            deferred_collapse: Vec::new(),
            park_settle_frames: 0,
            park_settle_dims: None,
            timer_fires: 0,
            wake_trace: WakeTrace::default(),
            wake_trace_logging: std::env::var_os("GLANCE_WAKE_TRACE").is_some(),
            command_sink: None,
        };
        state.presentation.set_motion(state.motion_spec());
        state
    }

    pub fn from_app_config(config: AppConfig, geometry: NotchGeometry) -> Self {
        let mut state = Self {
            machine: NotchMachine::from_app_config(config, geometry),
            hover_enter: None,
            synthetic_hover: None,
            hover_leave: None,
            deep_dormant: None,
            gpu_release: None,
            calendar_midnight: None,
            media_pause_grace: None,
            battery_alert_dismiss: None,
            preview_toggle: None,
            calendar_now_epoch_secs: current_unix_epoch_secs(),
            shelf_pixels: HashMap::new(),
            shelf_pixel_pool: Vec::new(),
            music_visuals: MusicLiveVisuals::new(),
            next_spectrum_due: None,
            next_media_time_due: None,
            native_media_time_sink: None,
            native_media_time_style: theme::media_time_style(),
            native_media_time_geometry: None,
            native_media_time_active: false,
            native_media_time_last: None,
            native_compact_style: theme::compact_media_time_style(),
            native_compact_spectrum: None,
            native_compact_time: None,
            native_compact_active: false,
            presentation: ShellPresentation::default(),
            frames_built: Cell::new(0),
            prime_frame_mark: 0,
            reduced_motion: Cell::new(false),
            last_now: Cell::new(0.0),
            deferred_collapse: Vec::new(),
            park_settle_frames: 0,
            park_settle_dims: None,
            timer_fires: 0,
            wake_trace: WakeTrace::default(),
            wake_trace_logging: std::env::var_os("GLANCE_WAKE_TRACE").is_some(),
            command_sink: None,
        };
        state.presentation.set_motion(state.motion_spec());
        state
    }

    pub fn with_command_sink(mut self, sink: CommandSink) -> Self {
        self.command_sink = Some(sink);
        self
    }

    /// The shared motion language for this animation-speed preference.
    pub fn motion_spec(&self) -> MotionSpec {
        self.machine.app_config().motion_spec()
    }

    /// The shared motion language after Reduce Motion is applied.
    pub fn motion_spec_for(&self, reduced_motion: bool) -> MotionSpec {
        self.machine.app_config().motion_spec_for(reduced_motion)
    }

    /// Whether the latest `view` pass observed the system Reduce Motion preference.
    ///
    /// `view` is the only place Rune exposes the preference, so it records the frame's value
    /// here. The next dispatch — entrance, collapse deadline or music/spectrum sync — then uses
    /// the reduced spec without a timer, thread, or extra wake.
    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion.get()
    }

    pub fn set_command_sink(&mut self, sink: CommandSink) {
        self.command_sink = Some(sink);
    }

    /// Installs the native elapsed/seek sink (the macOS app wires this to `glance-macos`).
    pub fn with_native_media_time_sink(mut self, sink: MediaTimeSink) -> Self {
        self.native_media_time_sink = Some(sink);
        self
    }

    pub fn set_native_media_time_sink(&mut self, sink: MediaTimeSink) {
        self.native_media_time_sink = Some(sink);
    }

    /// Whether the expanded Home media pane is currently showing the native seek row.
    ///
    /// The native elapsed/seek view is an AppKit sibling above the Rune surface, outside the
    /// Rune scissor. It may only appear once the shell has actually settled at its expanded
    /// geometry; during priming/growing the Rune `Live` seek fallback is visible instead, and
    /// the shell clip keeps it inside the notch.
    pub fn native_media_time_visible(&self) -> bool {
        let presentation_ready = !self.presentation.is_visible()
            || (self.presentation.is_growing() && self.presentation.growth_settled());
        self.machine.is_expanded()
            && self.machine.active_tab() == NotchTab::Home
            && self.machine.media().track().is_some()
            && presentation_ready
            && !self.music_visuals.is_scrubbing()
    }

    /// Whether the last native update was accepted (Rune seek visuals are hidden behind it).
    pub const fn native_media_time_active(&self) -> bool {
        self.native_media_time_active
    }

    pub fn native_media_time_last_update(&self) -> Option<&MediaTimeUpdate> {
        self.native_media_time_last.as_ref()
    }

    pub const fn next_media_time_deadline(&self) -> Option<f64> {
        self.next_media_time_due
    }

    pub const fn media_time_geometry(&self) -> Option<MediaTimeGeometry> {
        self.native_media_time_geometry
    }

    pub fn media_time_style(&self) -> &MediaTimeStyle {
        &self.native_media_time_style
    }

    /// Current opacity of the Rune seek fallback (`0` = native layer owns the display).
    pub fn music_visuals_opacity(&self) -> f32 {
        self.music_visuals.seek_visual_opacity()
    }

    /// Current opacity of the Rune compact left wing (`0` = native layer owns it).
    pub fn music_visuals_compact_left_opacity(&self) -> f32 {
        self.music_visuals.compact_left_opacity()
    }

    /// The compact<->expanded crossfade at the last observed timeline instant.
    fn crossfade_now(&self) -> glance_core::presentation::ShellCrossfade {
        self.presentation
            .crossfade(self.last_now.get(), self.reduced_motion.get())
    }

    /// Whether this frame should hand the compact left wing to the native layer.
    ///
    /// True for a settled compact pill with a track, a native sink and no battery alert or
    /// full-screen auto-hide. During a compact-sourced grow the native layer additionally
    /// stays visible at its exact steady frame while it fades out in sync with the Rune
    /// wings (opacity carried on every `ShowCompact`); once the fade reaches `0` the generic
    /// refresh hides it. Collapses keep the established behaviour: the native wing returns
    /// when the shell lands, at full opacity, over the Rune fallback that faded in.
    pub fn native_compact_media_visible(&self) -> bool {
        if self.native_media_time_sink.is_none()
            || self.machine.battery().has_active_alert()
            || self.machine.is_fullscreen_auto_hidden()
            || self.machine.media().track().is_none()
        {
            return false;
        }
        if self.machine.is_compact_pill()
            && self.machine.automatic_music_pill_enabled()
            && !self.presentation.is_visible()
        {
            return true;
        }
        self.presentation.from_compact_pill()
            && (self.presentation.is_priming() || self.presentation.is_growing())
            && self.crossfade_now().compact_opacity > 0.0
    }

    /// Whether the native compact left wing accepted the last frame (Rune wing hidden).
    pub const fn native_compact_media_active(&self) -> bool {
        self.native_compact_active
    }

    /// The compact time-row geometry derived from the Rune cluster's laid-out right edge.
    ///
    /// One module (the core `compact_time_row_layout` rule) owns every piece of the row. The
    /// Rune cluster only reports where the wing's inset lands and how tall the line is; its
    /// child boxes are never used as a second source of truth.
    pub fn compact_media_geometry(&self, frame: &MediaTimeFrame) -> Option<CompactMediaGeometry> {
        let mut spectrum = self.native_compact_spectrum?;
        // Anchor both the synth bars and the clock row to the pill's authoritative vertical centre
        // (`dims.height * 0.5`) rather than Rune's transient `on_layout_tx` y (which can report a
        // stale ceiling/floor offset during a track change or collapse/resize frame). During a
        // compact-sourced grow the machine already reports expanded dimensions, so the centre
        // comes from the pinned compact rect instead — the same steady centre either way.
        let pill_centre = match self
            .presentation
            .compact_core_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH)
        {
            Some(rect)
                if self.presentation.from_compact_pill() || self.presentation.is_collapsing() =>
            {
                rect.y + rect.height * 0.5
            }
            _ => self.machine.dimensions().height * 0.5,
        };
        spectrum.y = pill_centre - spectrum.height * 0.5;
        if self.machine.app_config().compact_pill_layout == CompactPillLayout::Minimal {
            return Some(CompactMediaGeometry::synth_only(spectrum));
        }
        let time = self.native_compact_time?;
        let available_width =
            (time.x + time.width - (spectrum.x + spectrum.width) - COMPACT_TIME_MIN_SPACER)
                .max(0.0);
        let duration_text = frame.duration_known.then_some(frame.duration_text.as_str());
        // The row's font is derived from the available width, so probe once for it and then
        // place the authoritative line on the pill's centre.
        let probe = compact_time_row_layout(
            time.x + time.width,
            0.0,
            0.0,
            &frame.elapsed_text,
            duration_text,
            frame.duration_secs,
            available_width,
        );
        let line_height = compact_time_line_height(probe.font_size);
        let layout = compact_time_row_layout(
            time.x + time.width,
            pill_centre - line_height * 0.5,
            line_height,
            &frame.elapsed_text,
            duration_text,
            frame.duration_secs,
            available_width,
        );
        Some(CompactMediaGeometry::from_pill_parts(spectrum, layout))
    }

    pub fn set_compact_spectrum_layout(&mut self, rect: [f32; 4], tx: &mut Tx) {
        self.native_compact_spectrum = Some(Rect::new(rect[0], rect[1], rect[2], rect[3]));
        self.on_compact_layout_changed(tx);
    }

    pub fn set_compact_time_layout(&mut self, rect: [f32; 4], tx: &mut Tx) {
        self.native_compact_time = Some(Rect::new(rect[0], rect[1], rect[2], rect[3]));
        self.on_compact_layout_changed(tx);
    }

    fn on_compact_layout_changed(&mut self, tx: &mut Tx) {
        self.last_now.set(tx.clock());
        self.refresh_native_media_time(tx.clock(), true);
        if let Some(due) = self.next_media_time_due {
            tx.wake_at(due);
        }
        tx.live_only();
    }

    /// Layout seam from the expanded pane: derives every native box from one laid-out row.
    pub fn set_media_time_scrubber_layout(&mut self, rect: [f32; 4], tx: &mut Tx) {
        let row = Rect::new(rect[0], rect[1], rect[2], rect[3]);
        let duration_secs = self
            .machine
            .media()
            .track()
            .map_or(0.0, |track| track.duration_secs);
        let label_width =
            media_time_label_width(SEEK_TIME_FONT_SIZE, duration_secs).max(SEEK_LABEL_WIDTH);
        let track_width = (PLAYER_CONTENT_WIDTH - 2.0 * label_width - 2.0 * SEEK_ROW_GAP).max(60.0);
        self.native_media_time_geometry = Some(MediaTimeGeometry::from_scrubber_row(
            row,
            track_width,
            label_width,
            self.native_media_time_style.track_height,
        ));
        self.refresh_native_media_time(tx.clock(), true);
        if let Some(due) = self.next_media_time_due {
            tx.wake_at(due);
        }
        tx.live_only();
    }

    /// Layout seam from the seek track itself.
    ///
    /// The scrubber row keeps a fixed 270 pt width, so Taffy need not re-lay the row when the
    /// time labels grow for `h:mm:ss`. The track element does move and resize; deriving the row
    /// from its laid-out rect keeps the native labels and track aligned after a format change.
    pub fn set_media_time_track_layout(&mut self, rect: [f32; 4], tx: &mut Tx) {
        let duration_secs = self
            .machine
            .media()
            .track()
            .map_or(0.0, |track| track.duration_secs);
        let label_width =
            media_time_label_width(SEEK_TIME_FONT_SIZE, duration_secs).max(SEEK_LABEL_WIDTH);
        let row = Rect::new(
            rect[0] - SEEK_ROW_GAP - label_width,
            rect[1],
            PLAYER_CONTENT_WIDTH,
            rect[3],
        );
        self.native_media_time_geometry = Some(MediaTimeGeometry::from_scrubber_row(
            row,
            rect[2],
            label_width,
            self.native_media_time_style.track_height,
        ));
        self.refresh_native_media_time(tx.clock(), true);
        if let Some(due) = self.next_media_time_due {
            tx.wake_at(due);
        }
        tx.live_only();
    }

    /// Recomputes the native frame from [`glance_core::media::PlaybackClock`] and hands it to
    /// the sink. Pure UI-thread work: no thread or GPU submit is created here; the compact
    /// native sink arms its own one-shot label tick.
    fn refresh_native_media_time(&mut self, now: f64, force: bool) {
        if self.native_compact_media_visible() {
            self.refresh_native_compact_media_time(now, force);
            return;
        }
        self.deactivate_native_compact();

        let Some(sink) = self.native_media_time_sink.clone() else {
            self.native_media_time_active = false;
            self.music_visuals.set_native_seek_visible(false);
            self.next_media_time_due = None;
            return;
        };

        if !self.native_media_time_visible() {
            if !self
                .native_media_time_last
                .as_ref()
                .is_some_and(|update| matches!(update, MediaTimeUpdate::Hide))
            {
                let _ = sink(MediaTimeUpdate::Hide);
                self.native_media_time_last = Some(MediaTimeUpdate::Hide);
            }
            self.native_media_time_active = false;
            self.music_visuals.set_native_seek_visible(false);
            self.next_media_time_due = None;
            return;
        }

        let (Some(geometry), Some(track)) = (
            self.native_media_time_geometry,
            self.machine.media().track(),
        ) else {
            return;
        };
        let frame = MediaTimeFrame::at(track, self.machine.media().clock(), now);
        let playing = frame.playing;
        let elapsed = frame.elapsed_secs;
        let playback_rate = track.playback_rate;
        let update = MediaTimeUpdate::Show {
            style: self.native_media_time_style.clone(),
            geometry,
            frame,
        };
        if force || self.native_media_time_last.as_ref() != Some(&update) {
            let accepted = sink(update.clone());
            self.native_media_time_active = accepted;
            self.music_visuals.set_native_seek_visible(accepted);
            self.native_media_time_last = Some(update);
            if !accepted {
                // No native layer (headless scene or failed install): keep the Rune `Live`
                // fallback visible and do not arm a timer nothing can display.
                self.next_media_time_due = None;
                return;
            }
        }
        self.next_media_time_due = if playing {
            next_update_due(now, elapsed, true, false, playback_rate)
        } else {
            None
        };
    }

    /// Hands the compact left wing its authoritative frame; the native view ticks the label.
    ///
    /// The first frame before Rune has laid the wing out is a `Hide`: the native view must never
    /// show at stale expanded coordinates. Once the laid-out geometry exists, every dispatched
    /// frame reads the same [`PlaybackClock`] the expanded card uses, so a late native tick
    /// self-corrects on the next media update. Paused playback shows one frozen frame and the
    /// sink stops its timer.
    fn refresh_native_compact_media_time(&mut self, now: f64, force: bool) {
        let Some(sink) = self.native_media_time_sink.clone() else {
            self.deactivate_native_compact();
            self.next_media_time_due = None;
            return;
        };
        self.native_media_time_active = false;
        self.music_visuals.set_native_seek_visible(false);

        let Some(track) = self.machine.media().track() else {
            self.await_compact_layout(&sink);
            return;
        };
        let frame = MediaTimeFrame::at(track, self.machine.media().clock(), now);
        let Some(geometry) = self.compact_media_geometry(&frame) else {
            self.await_compact_layout(&sink);
            return;
        };
        let track_id = track.track_id.clone();
        let playing = frame.playing;
        let synth = CompactSynth::for_track(&track_id, playing, self.reduced_motion.get());
        let mut style = self.native_compact_style.clone();
        style.font_size = geometry.font_size;
        // Steady state is fully opaque; only a compact-sourced grow carries a fade value, so
        // the native timer/synth dim in place with the Rune wings instead of snapping off.
        let opacity = if self.presentation.is_visible() && self.presentation.from_compact_pill() {
            self.presentation
                .crossfade(now, self.reduced_motion.get())
                .compact_opacity
        } else {
            1.0
        };
        let update = MediaTimeUpdate::ShowCompact {
            style,
            geometry,
            frame,
            synth,
            time_visible: self.machine.app_config().compact_pill_layout
                != CompactPillLayout::Minimal,
            opacity,
        };
        if force || self.native_media_time_last.as_ref() != Some(&update) {
            let accepted = sink(update.clone());
            self.native_compact_active = accepted;
            self.music_visuals.set_native_compact_visible(accepted);
            self.native_media_time_last = Some(update);
            if !accepted {
                // A failed native install keeps the Rune left wing visible and arms no timer.
                self.next_media_time_due = None;
                return;
            }
        }
        // The native view owns its label tick and digit roll. A Rune timer wake here
        // invalidates the runtime and builds a frame for a label Rune never draws.
        self.next_media_time_due = None;
    }

    /// Waits for Rune to lay the compact wing out before the first native frame.
    ///
    /// Once the wing is already native-owned, a missing rectangle (for example a track moving
    /// from unknown to known duration) keeps the last frame in place instead of flickering back
    /// to the Rune labels: the layout pass running this frame supplies the new geometry.
    fn await_compact_layout(&mut self, sink: &MediaTimeSink) {
        self.next_media_time_due = None;
        if self.native_compact_active {
            return;
        }
        if !self
            .native_media_time_last
            .as_ref()
            .is_some_and(|update| matches!(update, MediaTimeUpdate::Hide))
        {
            let _ = sink(MediaTimeUpdate::Hide);
            self.native_media_time_last = Some(MediaTimeUpdate::Hide);
        }
        self.music_visuals.set_native_compact_visible(false);
    }

    fn deactivate_native_compact(&mut self) {
        self.native_compact_active = false;
        self.music_visuals.set_native_compact_visible(false);
    }

    pub const fn machine(&self) -> &NotchMachine {
        &self.machine
    }

    pub fn machine_mut(&mut self) -> &mut NotchMachine {
        &mut self.machine
    }

    pub const fn calendar_now_epoch_secs(&self) -> i64 {
        self.calendar_now_epoch_secs
    }

    /// Bounded recent wake evidence (oldest first).
    pub const fn wake_trace(&self) -> &WakeTrace {
        &self.wake_trace
    }

    /// The current shell presentation (entrance/collapse stage and geometry).
    pub const fn presentation(&self) -> &ShellPresentation {
        &self.presentation
    }

    /// Records that the native overlay surface exists. The app calls this from Rune's
    /// `on_created`, which fires for a prewarmed or first-shown panel before it draws.
    pub fn note_overlay_surface_ready(&mut self, now: f64) {
        self.wake_trace.mark(WakeStage::Surface, now);
    }

    /// Enables the one-line-per-settled-wake diagnostics for tests and live harnesses.
    pub fn set_wake_trace_logging(&mut self, enabled: bool) {
        self.wake_trace_logging = enabled;
    }

    /// Returns the bounded GPU `Pixels` thumbnail handle for shelf item `id`, if cached.
    pub fn shelf_pixels(&self, id: &str) -> Option<&Pixels> {
        self.shelf_pixels.get(id)
    }

    /// Number of currently live GPU `Pixels` handles for File Shelf thumbnails (`<= 16`, `0` in DeepDormant).
    pub fn shelf_pixels_len(&self) -> usize {
        self.shelf_pixels.len()
    }

    fn recycle_shelf_pixel(&mut self, px: Pixels) {
        if px.size() != (1, 1) {
            px.set(1, 1, vec![0, 0, 0, 0]);
        }
        if self.shelf_pixel_pool.len() < glance_core::shelf::THUMBNAIL_MAX_ENTRIES {
            self.shelf_pixel_pool.push(px);
        }
    }

    fn upload_shelf_pixel(&mut self, id: String, width: u32, height: u32, rgba: Vec<u8>) {
        let px = match self.shelf_pixels.remove(&id) {
            Some(existing) => existing,
            None => self.shelf_pixel_pool.pop().unwrap_or_default(),
        };
        px.set(width, height, rgba);
        self.shelf_pixels.insert(id, px);
    }

    /// Directly configures File Shelf items and optional thumbnails for deterministic
    /// headless `--scene` snapshots and UI tests. Drop state is configured separately.
    pub fn set_shelf_scene(
        &mut self,
        items: Vec<ShelfEntry>,
        thumbnails: Vec<(String, ThumbnailImage)>,
    ) {
        self.clear_shelf_pixels();
        for (id, thumb) in &thumbnails {
            self.upload_shelf_pixel(id.clone(), thumb.width, thumb.height, thumb.rgba.clone());
        }
        self.machine.shelf_mut().set_for_scene(items, thumbnails);
        self.sync_shelf_pixels();
    }

    /// Directly configures the shared drop target for deterministic headless `--scene`
    /// snapshots and UI tests.
    pub fn set_drop_scene(&mut self, target: DropTarget) {
        self.machine.set_drop_for_scene(target);
    }

    /// Directly shows a refused promised/image payload in deterministic scenes and tests.
    pub fn set_drop_rejection_scene(&mut self, zone: DropZone, message: &str) {
        self.machine.set_drop_rejection_for_scene(zone, message);
    }

    /// Directly configures AirDrop sharing state for deterministic headless `--scene` snapshots
    /// and UI tests. Drop-zone highlight state lives on the machine's single drop state.
    pub fn set_share_scene(
        &mut self,
        active: Option<ActiveShareSession>,
        last_outcome: Option<ShareOutcome>,
    ) {
        self.machine.share_mut().set_for_scene(active, last_outcome);
    }

    fn sync_shelf_pixels(&mut self) {
        let stale_ids: Vec<String> = self
            .shelf_pixels
            .keys()
            .filter(|id| self.machine.shelf().thumbnail(id).is_none())
            .cloned()
            .collect();
        for id in stale_ids {
            if let Some(px) = self.shelf_pixels.remove(&id) {
                self.recycle_shelf_pixel(px);
            }
        }
        set_shelf_thumbnail_bytes(self.machine.shelf().thumbnail_cache_bytes());
    }

    fn clear_shelf_pixels(&mut self) {
        let drained: Vec<Pixels> = self.shelf_pixels.drain().map(|(_, px)| px).collect();
        for px in drained {
            self.recycle_shelf_pixel(px);
        }
        self.shelf_pixels.shrink_to_fit();
        set_shelf_thumbnail_bytes(0);
    }

    pub(crate) const fn music_visuals(&self) -> &MusicLiveVisuals {
        &self.music_visuals
    }

    /// Returns the dimensions of the single reused GPU [`rune::Pixels`] artwork slot.
    pub fn artwork_pixel_size(&self) -> (u32, u32) {
        self.music_visuals.artwork_pixel_size()
    }

    /// Stores the bounded decoded cover in the durable [`glance_core::media::ArtworkStore`]
    /// and uploads it into the single reused GPU pixel slot when a media surface is visible.
    ///
    /// `owner` is the identity of the track the cover was decoded for; the core drops the
    /// update when that track is no longer selected.
    pub fn set_artwork(
        &mut self,
        owner: MediaIdentity,
        decoded: DecodedArtwork,
        tx: &mut Tx,
    ) -> bool {
        let changed = self.dispatch(
            PlatformEvent::MediaArtworkUpdated {
                owner,
                artwork: decoded,
            },
            tx,
        );
        self.sync_artwork_pixels();
        changed
    }

    /// Directly configures Music state, optional bounded artwork, and clock for headless scenes.
    pub fn set_music_scene(
        &mut self,
        track: Option<MediaTrack>,
        artwork: Option<DecodedArtwork>,
        now_secs: f64,
    ) {
        self.media_pause_grace = None;
        self.machine
            .media_mut()
            .set_for_scene(track, artwork, now_secs);
        self.next_spectrum_due = None;
        self.next_media_time_due = None;
        self.native_media_time_geometry = None;
        self.native_media_time_last = None;
        self.native_media_time_active = false;
        self.native_compact_spectrum = None;
        self.native_compact_time = None;
        self.native_compact_active = false;
        self.music_visuals.set_native_seek_visible(false);
        self.music_visuals.set_native_compact_visible(false);
        self.sync_artwork_pixels();
        self.music_visuals.sync_from_track(
            self.machine.media().track(),
            now_secs,
            true,
            Some(self.machine.media().clock()),
            self.motion_spec_for(self.reduced_motion.get()),
            self.native_compact_media_visible(),
        );
    }

    /// Re-uploads the retained cover into the GPU slot after Deep Dormant/reopen, and
    /// clears it when a real track change or source clear removed the current cover.
    fn sync_artwork_pixels(&mut self) {
        if self.machine.is_dormant() {
            return;
        }
        let fingerprint = self.machine.media().artwork_fingerprint();
        if let Some(artwork) = self.machine.media().artwork() {
            if self.music_visuals.artwork_fingerprint() != Some(artwork.fingerprint) {
                let (width, height) = (artwork.width, artwork.height);
                let rgba = artwork.rgba.clone();
                self.music_visuals
                    .set_artwork(width, height, rgba, artwork.fingerprint);
            }
        } else if fingerprint.is_none() && self.music_visuals.artwork_pixel_size() != (1, 1) {
            self.music_visuals.clear_artwork();
        }
    }

    pub(crate) fn handle_music_scrub_drag(&mut self, drag: &Drag, tx: &mut Tx) {
        let duration = self
            .machine
            .media()
            .track()
            .map_or(0.0, |t| t.duration_secs);
        let was_scrubbing = self.music_visuals.is_scrubbing();
        let target = self.music_visuals.handle_scrub_drag(drag, duration);
        let now = tx.clock();
        if let Some(target_secs) = target {
            let _ = self.dispatch(
                PlatformEvent::MediaTransport {
                    command: MediaCommand::Seek {
                        position_secs: target_secs,
                    },
                    now_secs: now,
                },
                tx,
            );
        }
        let scrubbing = self.music_visuals.is_scrubbing();
        if target.is_none() && was_scrubbing != scrubbing {
            // Hide the native layer for the drag (the 120 Hz Rune `Live` preview owns it) and
            // resync the native frame from the clock when the drag is cancelled.
            self.refresh_native_media_time(now, true);
            if let Some(due) = self.next_media_time_due {
                tx.wake_at(due);
            }
        }
        if target.is_none() {
            tx.live_only();
        }
    }

    /// Forces phase cleanly for deterministic headless `--scene` snapshots.
    pub fn set_scene_phase(&mut self, phase: NotchPhase) {
        self.hover_enter = None;
        self.synthetic_hover = None;
        self.hover_leave = None;
        self.deep_dormant = None;
        self.media_pause_grace = None;
        self.battery_alert_dismiss = None;
        self.presentation.reset();
        self.deferred_collapse.clear();
        self.park_settle_frames = 0;
        self.park_settle_dims = None;
        self.next_media_time_due = None;
        self.native_media_time_geometry = None;
        self.native_media_time_last = None;
        self.native_media_time_active = false;
        self.native_compact_spectrum = None;
        self.native_compact_time = None;
        self.native_compact_active = false;
        self.music_visuals.set_native_seek_visible(false);
        self.music_visuals.set_native_compact_visible(false);
        self.machine.set_phase_for_scene(phase);
    }

    /// Forces active expanded tab for deterministic headless `--scene` snapshots.
    pub fn set_scene_tab(&mut self, tab: NotchTab) {
        self.machine.set_active_tab(tab);
    }

    /// Deterministic first visible grow frame: compact shell primed toward the expanded target,
    /// with the body mounted and clipped. Used by headless pixel evidence for #31.
    pub fn set_scene_wake_priming(&mut self) {
        self.set_scene_phase(NotchPhase::ExpandedNotch);
        let from = NotchDimensions::compact_pill_for_layout(
            self.machine.geometry(),
            self.machine.app_config().compact_pill_layout,
        );
        self.presentation
            .begin_expand(from, NotchDimensions::expanded(), 0.0);
        self.prime_frame_mark = self.frames_built.get();
    }

    /// Deterministic mid-collapse frame: expanded body kept fixed while the shell has already
    /// been retargeted to the closed notch. Used by headless pixel evidence for #31.
    pub fn set_scene_wake_collapsing(&mut self) {
        self.set_scene_phase(NotchPhase::ExpandedNotch);
        let from = NotchDimensions::expanded();
        let to = NotchDimensions::closed(self.machine.geometry());
        self.presentation.begin_expand(from, from, 0.0);
        let _ = self.presentation.begin_collapse(from, to, 0.0);
    }

    /// Directly configures Battery snapshot and optional active alert for deterministic `--scene` snapshots.
    pub fn set_battery_scene(
        &mut self,
        snapshot: Option<BatterySnapshot>,
        alert: Option<BatteryAlertKind>,
    ) {
        self.battery_alert_dismiss = None;
        self.machine.battery_mut().set_for_scene(snapshot, alert);
    }

    /// Enters initial Tier 0 Dormant (or `CompactPill` if live activity is already present),
    /// scheduling the one-shot `DeepDormant` countdown via `Tx::wake_at`.
    pub fn start_dormant(&mut self, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let prev_dims = self.machine.dimensions();
        let effects = self.machine.start_dormant();
        let defer_collapse = self.sync_shell_presentation(prev_phase, prev_dims, tx);
        self.apply_effects(effects, tx, defer_collapse);
        self.refresh_native_media_time(tx.clock(), true);
        self.machine.phase() != prev_phase
    }

    /// Directly configures Calendar state and timestamp for deterministic headless scenes & tests.
    pub fn set_calendar_scene(
        &mut self,
        auth_status: CalendarAuthStatus,
        snapshot: Option<CalendarWeekSnapshot>,
        now_epoch_secs: i64,
    ) {
        self.calendar_midnight = None;
        self.calendar_now_epoch_secs = now_epoch_secs;
        self.machine
            .calendar_mut()
            .set_for_scene(auth_status, snapshot, now_epoch_secs);
    }

    /// Directly selects a day for deterministic headless scenes (calendar snapshots/tests).
    pub fn set_calendar_selected_day_scene(&mut self, index: usize) {
        self.machine.calendar_mut().select_day_for_scene(index);
    }

    /// Updates connected displays through the core state machine.
    pub fn set_displays(&mut self, displays: Vec<DisplayGeometry>, tx: &mut Tx) -> bool {
        self.dispatch(PlatformEvent::DisplaysChanged(displays), tx)
    }

    /// Updates timings and reschedules an active `DeepDormant` countdown if needed.
    pub fn update_config(&mut self, config: NotchConfig, tx: &mut Tx) -> bool {
        let prev_phase = self.machine.phase();
        let prev_dims = self.machine.dimensions();
        let effects = self.machine.update_config(config);
        let defer_collapse = self.sync_shell_presentation(prev_phase, prev_dims, tx);
        self.apply_effects(effects, tx, defer_collapse);
        self.machine.phase() != prev_phase
    }

    /// Dispatches one [`PlatformEvent`] through [`NotchMachine`], scheduling one-shot
    /// Rune clock wakes for timers and forwarding platform commands to the installed sink.
    pub fn dispatch(&mut self, event: PlatformEvent, tx: &mut Tx) -> bool {
        self.last_now.set(tx.clock());
        let prev_phase = self.machine.phase();
        let prev_dims = self.machine.dimensions();
        let prev_geom = self.machine.geometry();
        let prev_tab = self.machine.active_tab();
        let prev_cal_rev = self.machine.calendar().revision();
        let prev_media_rev = self.machine.media().revision();
        let prev_bat_rev = self.machine.battery().revision();
        let prev_shelf_rev = self.machine.shelf().revision();
        let prev_share_rev = self.machine.share().revision();
        let was_compact_music =
            prev_phase == NotchPhase::CompactPill && !self.machine.battery().has_active_alert();

        // Wake evidence starts at the earliest pointer event that can lead to an expansion.
        // A prewarm command later reuses this sample rather than starting a second one.
        if !prev_phase.is_expanded()
            && matches!(
                &event,
                PlatformEvent::PointerEnteredNotch
                    | PlatformEvent::TimerFired {
                        kind: TimerKind::SyntheticHoverEnter,
                        ..
                    }
            )
        {
            self.wake_trace.begin_if_idle(prev_phase, tx.clock());
        }
        let cancel_wake = matches!(
            &event,
            PlatformEvent::PointerLeftNotch
                | PlatformEvent::ForceDeepDormant
                | PlatformEvent::SystemWillSleep { .. }
                | PlatformEvent::SystemDidWake { .. }
                | PlatformEvent::PointerWakeArmed {
                    pointer_inside: false
                }
        );
        let is_power_transition = matches!(
            &event,
            PlatformEvent::SystemWillSleep { .. } | PlatformEvent::SystemDidWake { .. }
        );

        match &event {
            PlatformEvent::CalendarUpdated { now_epoch_secs, .. } => {
                self.calendar_now_epoch_secs = *now_epoch_secs;
            }
            PlatformEvent::SystemDidWake {
                wall_epoch_secs, ..
            } if *wall_epoch_secs > 0 => {
                self.calendar_now_epoch_secs = *wall_epoch_secs;
            }
            _ => {}
        }

        let thumb_upload_id = match &event {
            PlatformEvent::ShelfThumbnailReady { id, .. } => Some(id.clone()),
            _ => None,
        };

        let calendar_trace = match &event {
            PlatformEvent::SetCalendarEnabled(enabled) => Some(format!("ui.enable={enabled}")),
            PlatformEvent::CalendarAccessRequested => Some(String::from("ui.access_requested")),
            PlatformEvent::CalendarAuthChanged(status) => Some(format!("ui.auth={status:?}")),
            PlatformEvent::CalendarUpdated { .. } => Some(String::from("ui.week_updated")),
            PlatformEvent::CalendarStoreChanged => Some(String::from("ui.store_changed")),
            _ => None,
        };
        let effects = self.machine.handle(event);
        if let Some(trace) = calendar_trace {
            let calendar = self.machine.calendar();
            let items = calendar
                .snapshot()
                .map(|snapshot| {
                    snapshot
                        .days()
                        .iter()
                        .map(glance_core::calendar::CalendarDayBucket::item_count)
                        .sum::<usize>()
                })
                .unwrap_or(0);
            glance_core::diag::event(glance_core::diag::Level::Info, "calendar.ui")
                .field("trigger", trace)
                .field("enabled", calendar.is_enabled())
                .field("auth", format_args!("{:?}", calendar.auth_status()))
                .field("initialized", calendar.is_initialized())
                .field("has_snapshot", calendar.snapshot().is_some())
                .field("week", calendar.week_offset_weeks())
                .field("items", items)
                .emit();
        }
        let defer_collapse = if is_power_transition {
            self.deferred_collapse.clear();
            self.park_settle_frames = 0;
            self.park_settle_dims = None;
            self.presentation.reset();
            false
        } else {
            self.sync_shell_presentation(prev_phase, prev_dims, tx)
        };

        if self.machine.shelf().revision() != prev_shelf_rev {
            if let Some(id) = thumb_upload_id
                && let Some(thumb) = self.machine.shelf().thumbnail(&id)
            {
                let (w, h, rgba) = (thumb.width, thumb.height, thumb.rgba.clone());
                self.upload_shelf_pixel(id, w, h, rgba);
            }
            self.sync_shelf_pixels();
        }

        self.apply_effects(effects, tx, defer_collapse);

        let now = tx.clock();
        let is_compact_music =
            self.machine.is_compact_pill() && !self.machine.battery().has_active_alert();
        let entered_compact_music = is_compact_music && !was_compact_music;

        if self.machine.is_dormant() {
            self.music_visuals.disarm_spectrum_burst();
            self.next_spectrum_due = None;
            self.next_media_time_due = None;
        } else {
            self.music_visuals.sync_from_track(
                self.machine.media().track(),
                now,
                entered_compact_music,
                Some(self.machine.media().clock()),
                self.motion_spec_for(self.reduced_motion.get()),
                self.native_compact_media_visible(),
            );
            self.schedule_music_live_tick_if_needed(now, tx);
        }
        self.refresh_native_media_time(now, true);
        if let Some(due) = self.next_media_time_due {
            tx.wake_at(due);
        }
        self.sync_artwork_pixels();

        if cancel_wake {
            self.wake_trace.cancel_if_pending(now);
        }

        self.machine.phase() != prev_phase
            || self.machine.geometry() != prev_geom
            || self.machine.active_tab() != prev_tab
            || self.machine.calendar().revision() != prev_cal_rev
            || self.machine.media().revision() != prev_media_rev
            || self.machine.battery().revision() != prev_bat_rev
            || self.machine.shelf().revision() != prev_shelf_rev
            || self.machine.share().revision() != prev_share_rev
    }

    fn schedule_music_live_tick_if_needed(&mut self, now: f64, tx: &mut Tx) {
        if !self.machine.media().is_playing() {
            self.next_spectrum_due = None;
            return;
        }
        if self.machine.is_compact_pill() && !self.machine.battery().has_active_alert() {
            if self.music_visuals.is_spectrum_burst_active(now) {
                let due = now + SPECTRUM_TICK_SECS;
                self.next_spectrum_due = Some(due);
                tx.wake_at(due);
            } else {
                self.next_spectrum_due = None;
            }
        } else {
            self.next_spectrum_due = None;
        }
    }

    /// Keeps the shell presentation in step with a machine phase change.
    ///
    /// Returns whether the effect list belongs to a collapse and must be held until the
    /// shell has shrunk into its target shape.
    fn sync_shell_presentation(
        &mut self,
        prev_phase: NotchPhase,
        prev_dims: glance_core::display::NotchDimensions,
        tx: &mut Tx,
    ) -> bool {
        self.presentation
            .set_motion(self.motion_spec_for(self.reduced_motion.get()));
        let next_phase = self.machine.phase();
        if next_phase == prev_phase {
            return self.presentation.is_collapsing();
        }
        if next_phase == NotchPhase::ExpandedNotch && !prev_phase.is_expanded() {
            self.deferred_collapse.clear();
            // A new show cancels a park still settling its closed-shell frame.
            self.park_settle_frames = 0;
            self.park_settle_dims = None;
            let now = tx.clock();
            self.wake_trace.begin_if_idle(prev_phase, now);
            // A music compact pill crossfades in place (wings pinned at their steady rect,
            // expanded body held until they clear); every other entrance keeps the immediate
            // body mount. A battery-alert pill is not the music wings, so it is excluded.
            let from_compact_music =
                prev_phase == NotchPhase::CompactPill && !self.machine.battery().has_active_alert();
            if from_compact_music {
                self.presentation.begin_expand_from_compact_pill(
                    prev_dims,
                    self.machine.dimensions(),
                    now,
                );
            } else {
                self.presentation
                    .begin_expand(prev_dims, self.machine.dimensions(), now);
            }
            if self.presentation.is_priming() {
                // A poll may run before Rune renders this commit; the mark proves the frame
                // that renders `from` happened before `advance` may retarget to the grow.
                self.prime_frame_mark = self.frames_built.get();
            }
            if let Some(due) = self.presentation.next_deadline() {
                tx.wake_at(due);
            }
            return false;
        }

        if prev_phase == NotchPhase::ExpandedNotch
            && matches!(
                next_phase,
                NotchPhase::WarmDormant | NotchPhase::CompactPill
            )
        {
            let collapsing =
                self.presentation
                    .begin_collapse(prev_dims, self.machine.dimensions(), tx.clock());
            if collapsing && let Some(due) = self.presentation.next_deadline() {
                tx.wake_at(due);
            }
            return collapsing;
        }

        // A direct park or an override while collapsing: the new phase's own resize/show/
        // park commands are authoritative, so drop anything the previous collapse held.
        // Anything but an already-parked DeepDormant may still have a visible overlay (the
        // warm/compact shell has no presentation), so give it a settled empty frame. The
        // runtime's at-rest release then keeps only the closed shell, not the expanded body.
        let may_be_visible =
            self.presentation.is_visible() || prev_phase != NotchPhase::DeepDormant;
        self.deferred_collapse.clear();
        if next_phase == NotchPhase::DeepDormant && may_be_visible {
            // Hold the closed shell for one settled frame; the app hides shortly after, so
            // the surface releases cleanly and its pacing lands on idle.
            self.park_settle_frames = 1;
            self.park_settle_dims = Some(self.machine.dimensions());
            tx.wake_at(tx.clock() + 2.0 / 120.0);
        }
        self.presentation.reset();
        false
    }

    fn apply_effects(
        &mut self,
        effects: Effects<PlatformCommand>,
        tx: &mut Tx,
        defer_collapse: bool,
    ) {
        for cmd in effects {
            // A direct park holds the hide until the closed shell has committed, so the last
            // tree is empty and an overlay at rest releases the collapsed content caches.
            let settle_park =
                self.park_settle_frames > 0 && matches!(cmd, PlatformCommand::ParkGpuSurface);
            if (defer_collapse && Self::defer_during_collapse(&cmd)) || settle_park {
                self.deferred_collapse.push(cmd);
            } else {
                self.apply_command(cmd, tx);
            }
        }
    }

    /// Commands that must not run until the shell has shrunk into its target shape.
    fn defer_during_collapse(cmd: &PlatformCommand) -> bool {
        glance_core::presentation::defer_until_collapse_lands(cmd)
    }

    fn flush_deferred_collapse(&mut self, tx: &mut Tx) {
        let deferred = std::mem::take(&mut self.deferred_collapse);
        for cmd in deferred {
            self.apply_command(cmd, tx);
        }
    }

    fn apply_command(&mut self, cmd: PlatformCommand, tx: &mut Tx) {
        match cmd {
            PlatformCommand::ScheduleTimer {
                kind,
                attempt,
                delay,
            } => {
                let due = tx.clock() + delay.as_secs_f64();
                *self.timer_slot_mut(kind) = Some(PendingTimer { attempt, due });
                tx.wake_at(due);
            }
            PlatformCommand::CancelTimer { kind } => {
                *self.timer_slot_mut(kind) = None;
            }
            PlatformCommand::ReleaseOverlayKeys => {
                // Drop element focus now and let the native sink resign the nonactivating
                // panel's key window. The previous app was never activated, so its key window
                // is waiting behind the notch.
                tx.blur();
                if let Some(sink) = &self.command_sink {
                    sink(PlatformCommand::ReleaseOverlayKeys);
                }
            }
            other @ PlatformCommand::EnterWarmDormant => {
                tx.settle();
                tx.blur();
                if let Some(sink) = &self.command_sink {
                    sink(other);
                }
            }
            PlatformCommand::ParkGpuSurface => {
                tx.settle();
                tx.blur();
                if let Some(sink) = &self.command_sink {
                    sink(PlatformCommand::ParkGpuSurface);
                }
            }
            PlatformCommand::ReleaseGpuSurface => {
                // Same surface teardown as Deep Dormant, but the phase stays WarmDormant: the
                // runtime's caches remain warm and the next hover prewarms a fresh device.
                tx.settle();
                tx.blur();
                if let Some(sink) = &self.command_sink {
                    sink(PlatformCommand::ReleaseGpuSurface);
                }
            }
            PlatformCommand::TrimEphemeralCaches => {
                // Release 100% of bounded GPU `Pixels` handles (Shelf thumbnails + Music artwork)
                // so Deep Dormant memory returns cleanly to baseline.
                self.clear_shelf_pixels();
                self.music_visuals.clear_artwork();
                self.music_visuals.disarm_spectrum_burst();
                self.next_spectrum_due = None;
                self.next_media_time_due = None;
                self.native_media_time_active = false;
                self.native_compact_active = false;
                self.music_visuals.set_native_seek_visible(false);
                self.music_visuals.set_native_compact_visible(false);
                if let Some(sink) = self.native_media_time_sink.clone() {
                    let _ = sink(MediaTimeUpdate::Hide);
                    self.native_media_time_last = Some(MediaTimeUpdate::Hide);
                }
                if let Some(sink) = &self.command_sink {
                    sink(PlatformCommand::TrimEphemeralCaches);
                }
            }
            PlatformCommand::PrewarmOverlay => {
                // The overlay surface is created now, but the dormant view stays empty: only the
                // following ShowOverlay reveals the notch.
                self.wake_trace
                    .begin_if_idle(self.machine.phase(), tx.clock());
                self.wake_trace.mark(WakeStage::Prewarm, tx.clock());
                if let Some(sink) = &self.command_sink {
                    sink(PlatformCommand::PrewarmOverlay);
                }
            }
            other @ (PlatformCommand::SetOverlayDisplay { .. }
            | PlatformCommand::ReconcileDisplays
            | PlatformCommand::ResizeOverlay { .. }
            | PlatformCommand::SetOverlayInput(_)
            | PlatformCommand::ShowOverlay
            | PlatformCommand::SetPassiveEdgeMonitor { .. }
            | PlatformCommand::SetPassiveEdgeFocus(_)
            | PlatformCommand::RequestOverlayKeys
            | PlatformCommand::ResyncOverlayPointer
            | PlatformCommand::SetShelfPasteShortcut { .. }
            | PlatformCommand::InitCalendar
            | PlatformCommand::RequestCalendarAccess
            | PlatformCommand::RefreshCalendar { .. }
            | PlatformCommand::RecheckCalendarAuth
            | PlatformCommand::SetReminderCompleted { .. }
            | PlatformCommand::ShutdownCalendar
            | PlatformCommand::SaveShelf(_)
            | PlatformCommand::ReadShelfPasteboard
            | PlatformCommand::WritePasteboardSelection { .. }
            | PlatformCommand::PreviewShelfItems { .. }
            | PlatformCommand::PrepareShelfItem { .. }
            | PlatformCommand::RequestShelfThumbnail { .. }
            | PlatformCommand::RevalidateShelfItems(_)
            | PlatformCommand::RevealShelfItem { .. }
            | PlatformCommand::ShareItems { .. }
            | PlatformCommand::CancelShare { .. }
            | PlatformCommand::SetExcludeFromCapture { .. }
            | PlatformCommand::SetMenuBarIconVisible { .. }
            | PlatformCommand::SaveConfig(_)
            | PlatformCommand::OpenSettings { .. }
            | PlatformCommand::QuitApp
            | PlatformCommand::SendMediaCommand { .. }
            | PlatformCommand::SetUniversalMediaRemote { .. }
            | PlatformCommand::ProbeMediaNowPlaying
            | PlatformCommand::HoverTrace { .. }) => {
                if let Some(sink) = &self.command_sink {
                    sink(other);
                }
            }
        }
    }

    /// Counts pending machine timers whose deadline is already at or before `now`.
    pub fn overdue_timer_count(&self, now: f64) -> usize {
        const EPS: f64 = 1e-6;
        [
            self.hover_enter,
            self.synthetic_hover,
            self.hover_leave,
            self.deep_dormant,
            self.gpu_release,
            self.calendar_midnight,
            self.media_pause_grace,
            self.battery_alert_dismiss,
            self.preview_toggle,
        ]
        .into_iter()
        .flatten()
        .filter(|timer| now + EPS >= timer.due)
        .count()
    }

    fn timer_slot_mut(&mut self, kind: TimerKind) -> &mut Option<PendingTimer> {
        match kind {
            TimerKind::HoverEnter => &mut self.hover_enter,
            TimerKind::SyntheticHoverEnter => &mut self.synthetic_hover,
            TimerKind::HoverLeave => &mut self.hover_leave,
            TimerKind::DeepDormant => &mut self.deep_dormant,
            TimerKind::GpuRelease => &mut self.gpu_release,
            TimerKind::CalendarMidnightRollover => &mut self.calendar_midnight,
            TimerKind::MediaPauseIdleGrace => &mut self.media_pause_grace,
            TimerKind::BatteryAlertDismiss => &mut self.battery_alert_dismiss,
            TimerKind::PreviewToggle => &mut self.preview_toggle,
        }
    }

    /// Checks one-shot timer deadlines against `now`, and updates `Live` music visuals ONLY
    /// while visible and actively playing (zero wakes and zero GPU submits when paused/dormant).
    pub fn poll_timers(&mut self, now: f64, tx: &mut Tx) -> bool {
        const EPS: f64 = 1e-6;
        self.last_now.set(now);
        let mut changed = false;

        // Reduce Motion may change while the shell is already awake. `view` records it in the
        // Cell; reconcile here so an in-flight collapse deadline uses the reduced spec without
        // waiting for a dispatch or creating a new timer/thread.
        let reduced_motion = self.reduced_motion.get();
        if self.presentation.motion().is_reduced() != reduced_motion {
            self.presentation
                .set_motion(self.motion_spec_for(reduced_motion));
            // The native compact synth is part of the frame, not a Rune view: re-send it so
            // Reduce Motion starts/stops the window-server loop without waiting for media.
            self.refresh_native_media_time(now, true);
        }

        if self.park_settle_frames == 1 {
            // This commit renders the settled closed shell; the next commit may go empty.
            self.park_settle_frames = 2;
            changed = true;
        } else if self.park_settle_frames == 2 {
            self.park_settle_frames = 0;
            self.park_settle_dims = None;
            // The body is gone from the last committed tree; release the surface now.
            self.flush_deferred_collapse(tx);
            changed = true;
        }

        let priming_rendered = self.frames_built.get() > self.prime_frame_mark;
        let tick = self.presentation.advance(now, priming_rendered);
        if tick.prime_pending {
            // The priming commit is still owed a rendered frame. Ask for exactly one more so
            // the poll that retargets can see it; never retarget before the frame exists.
            tx.wake_at(now + glance_core::presentation::PRIME_RETARGET_SECS);
            changed = true;
        }
        if tick.shape_advanced || tick.content_mounted || tick.growth_settled {
            changed = true;
        }
        if tick.growth_settled {
            // The grow landed; the native AppKit elapsed/seek row may appear now, while the
            // Rune seek fallback it covers has been visible and shell-clipped until here.
            self.refresh_native_media_time(now, true);
            if let Some(due) = self.next_media_time_due {
                tx.wake_at(due);
            }
        }
        if tick.collapse_finished {
            self.flush_deferred_collapse(tx);
            // The compact body is back on screen: hand the left wing to the native layer and
            // arm its one displayed-second wake from the same clock.
            self.refresh_native_media_time(now, true);
            if let Some(due) = self.next_media_time_due {
                tx.wake_at(due);
            }
            changed = true;
        }

        // Compact -> expanded crossfade: step the native timer/synth opacity with the Rune
        // wings for the first ~35% of the grow, at display cadence, only while the fade
        // window is open. This is bounded transition work (the shell spring is animating
        // anyway); steady compact playing still arms no Rune wake at all.
        if self.presentation.from_compact_pill()
            && (self.presentation.is_priming() || self.presentation.is_growing())
            && !reduced_motion
            && self.presentation.open_progress(now) < 1.0
        {
            self.refresh_native_media_time(now, true);
            tx.wake_at(now + 1.0 / 120.0);
            changed = true;
        }

        for kind in [
            TimerKind::HoverEnter,
            TimerKind::SyntheticHoverEnter,
            TimerKind::HoverLeave,
            TimerKind::DeepDormant,
            TimerKind::GpuRelease,
            TimerKind::CalendarMidnightRollover,
            TimerKind::MediaPauseIdleGrace,
            TimerKind::BatteryAlertDismiss,
            TimerKind::PreviewToggle,
        ] {
            let slot = *self.timer_slot_mut(kind);
            if let Some(timer) = slot {
                if now + EPS >= timer.due {
                    *self.timer_slot_mut(kind) = None;
                    self.timer_fires = self.timer_fires.saturating_add(1);
                    changed |= self.dispatch(
                        PlatformEvent::TimerFired {
                            kind,
                            attempt: timer.attempt,
                        },
                        tx,
                    );
                } else {
                    tx.wake_at(timer.due);
                }
            }
        }

        // Wake evidence for this frame, after any timer above started the expand. These marks
        // only read state the animation already advances; they never schedule an extra wake or
        // allocate on the idle path. `FirstFrame` waits for the priming commit to be rendered so
        // a poll that ran before the first paint cannot claim a frame that never existed.
        if self.wake_trace.is_pending()
            && self.presentation.is_visible()
            && (!self.presentation.is_priming() || priming_rendered)
        {
            self.wake_trace.mark(WakeStage::FirstFrame, now);
            if self.presentation.shows_content(false) {
                self.wake_trace.mark(WakeStage::Content, now);
            }
        }
        if self.wake_trace.is_pending()
            && let Some(due) = self.presentation.growth_settle_deadline()
            && now >= due
            && self.wake_trace.mark(WakeStage::Settled, now)
            && self.wake_trace_logging
            && let Some(line) = self.wake_trace.settled_diagnostics()
        {
            eprintln!("{line}");
        }

        // Native elapsed/seek: one wake at the next whole second while the expanded media
        // pane is visible and playing. This updates only the small AppKit layer, so it never
        // commits a Rune/Metal frame; paused or hidden playback leaves no deadline at all.
        if let Some(due) = self.next_media_time_due {
            if now + EPS >= due {
                self.refresh_native_media_time(now, true);
                if let Some(next) = self.next_media_time_due {
                    tx.wake_at(next);
                }
            } else {
                tx.wake_at(due);
            }
        }

        if reduced_motion {
            // A burst armed before the preference changed is shortened on the next frame; it
            // never restarts or extends, so no new wake is introduced.
            let reduced_burst_secs = self.motion_spec_for(true).spectrum_burst_secs;
            self.music_visuals
                .clamp_spectrum_burst(now, reduced_burst_secs);
        }

        if self.machine.media().is_playing() {
            if self.machine.is_compact_pill() && !self.machine.battery().has_active_alert() {
                if self.music_visuals.has_spectrum_burst() {
                    let due = self.next_spectrum_due.unwrap_or(now);
                    if now + EPS >= due {
                        let still_active = self.music_visuals.tick_spectrum(now);
                        if !changed {
                            tx.live_only();
                        }
                        if still_active {
                            let next_due = now + SPECTRUM_TICK_SECS;
                            self.next_spectrum_due = Some(next_due);
                            tx.wake_at(next_due);
                        } else {
                            self.next_spectrum_due = None;
                        }
                    } else {
                        tx.wake_at(due);
                    }
                } else {
                    self.next_spectrum_due = None;
                }
            } else {
                self.next_spectrum_due = None;
            }
        } else {
            self.next_spectrum_due = None;
        }

        changed
    }

    /// Number of one-shot deadlines that have fired since launch (live evidence).
    pub const fn timer_fires(&self) -> u64 {
        self.timer_fires
    }

    /// Armed one-shot timers as `(kind, remaining_ms)` at the Rune app clock `now`.
    pub fn pending_timers(&self, now: f64) -> Vec<(TimerKind, u64)> {
        let mut out = Vec::new();
        for kind in [
            TimerKind::HoverEnter,
            TimerKind::SyntheticHoverEnter,
            TimerKind::HoverLeave,
            TimerKind::DeepDormant,
            TimerKind::GpuRelease,
            TimerKind::CalendarMidnightRollover,
            TimerKind::MediaPauseIdleGrace,
            TimerKind::BatteryAlertDismiss,
            TimerKind::PreviewToggle,
        ] {
            if let Some(timer) = *self.timer_slot(kind) {
                let remaining_ms = ((timer.due - now).max(0.0) * 1000.0).round() as u64;
                out.push((kind, remaining_ms));
            }
        }
        out
    }

    const fn timer_slot(&self, kind: TimerKind) -> &Option<PendingTimer> {
        match kind {
            TimerKind::HoverEnter => &self.hover_enter,
            TimerKind::SyntheticHoverEnter => &self.synthetic_hover,
            TimerKind::HoverLeave => &self.hover_leave,
            TimerKind::DeepDormant => &self.deep_dormant,
            TimerKind::GpuRelease => &self.gpu_release,
            TimerKind::CalendarMidnightRollover => &self.calendar_midnight,
            TimerKind::MediaPauseIdleGrace => &self.media_pause_grace,
            TimerKind::BatteryAlertDismiss => &self.battery_alert_dismiss,
            TimerKind::PreviewToggle => &self.preview_toggle,
        }
    }

    pub fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if event.key == Key::Escape && self.machine.is_expanded() {
            return self.dispatch(PlatformEvent::EscapePressed, tx);
        }
        let plain_cmd = !event.mods.shift && !event.mods.alt && !event.mods.ctrl;
        let plain_space = !event.mods.cmd
            && !event.mods.shift
            && !event.mods.alt
            && !event.mods.ctrl
            && event.key == Key::Text(" ".into());
        // The Shelf is the notch's only keyboard mode; Space there asks the platform for the
        // native Quick Look preview of the selected entry. Home, hover and media never reach it.
        if plain_space
            && self.machine.is_expanded()
            && self.machine.active_tab() == NotchTab::Shelf
            && self.machine.shelf().selected_id().is_some()
        {
            let _ = self.dispatch(PlatformEvent::ShelfQuickLookRequested, tx);
            return true;
        }
        // The Shelf is the notch's only keyboard mode; Cmd+V there asks the platform for one
        // bounded pasteboard read (file URLs first, text fallback) and Cmd+C copies the
        // selected payload. Home, hover and media never reach this branch.
        if plain_cmd && self.machine.is_expanded() && self.machine.active_tab() == NotchTab::Shelf {
            if event.is_command('v') {
                let _ = self.dispatch(PlatformEvent::ShelfPasteRequested, tx);
                return true;
            }
            let has_selection = self
                .machine
                .shelf()
                .selected_id()
                .and_then(|id| self.machine.shelf().get(id))
                .is_some();
            if event.is_command('c') && has_selection {
                let _ = self.dispatch(PlatformEvent::ShelfCopyRequested, tx);
                return true;
            }
        }
        // ⌫/⌦ with no modifiers removes the whole selection from the Shelf in one pass. A
        // held key must not cascade: the OS auto-repeat is consumed but never dispatched.
        let plain_delete = !event.mods.cmd
            && !event.mods.shift
            && !event.mods.alt
            && !event.mods.ctrl
            && matches!(event.key, Key::Backspace | Key::Delete);
        if plain_delete
            && self.machine.is_expanded()
            && self.machine.active_tab() == NotchTab::Shelf
            && !self.machine.shelf().selected_ids().is_empty()
        {
            if !tx.key_repeat() {
                let _ = self.dispatch(PlatformEvent::RemoveShelfSelection, tx);
            }
            return true;
        }
        if plain_cmd && event.is_command(',') {
            let _ = self.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
            return true;
        }
        if plain_cmd && event.is_command('q') {
            let _ = self.dispatch(PlatformEvent::TrayAction(TrayAction::Quit), tx);
            return true;
        }
        false
    }
}

/// Rune `poll` entrypoint wired to [`NotchShellState::poll_timers`].
pub fn poll(state: &mut NotchShellState, now: f64, tx: &mut Tx) -> bool {
    state.poll_timers(now, tx)
}

/// Rune `on_key` entrypoint wired to [`NotchShellState::handle_key`].
pub fn on_key(state: &mut NotchShellState, event: &KeyEvent, tx: &mut Tx) -> bool {
    state.handle_key(event, tx)
}

/// Pure declarative view rendering the single-draw-call concave notch silhouette.
///
/// In `WarmDormant` and `DeepDormant`, renders an empty transparent root with zero `.hit()`
/// regions so Rune disables 120 Hz pointer polling and stops CVDisplayLink immediately.
/// When visible (`CompactPill` or `ExpandedNotch`), only `"notch-silhouette"` carries `.hit()`,
/// leaving all surrounding transparent space 100% click-through under `OverlayInput::Regions`.
pub fn view(state: &NotchShellState, cx: &mut Cx<NotchShellState>) -> El {
    // Every `view` pass belongs to a commit that goes on to the screen; the priming gate reads
    // this count to prove the frame at `from` exists before the next poll retargets to `to`.
    state
        .frames_built
        .set(state.frames_built.get().saturating_add(1));
    let reduced_motion = cx.is_reduced_motion();
    // Dispatch, collapse deadlines and the music spectrum all run outside `view`, so record
    // the frame's preference for them here. This is one `Cell` store: no timer, thread or wake.
    state.reduced_motion.set(reduced_motion);
    let motion = state.motion_spec_for(reduced_motion);
    let park_settle = state.park_settle_dims;
    let presentation_dims = state.presentation.dimensions_for_motion(reduced_motion);
    let Some(dims) = presentation_dims
        .or(park_settle)
        .or_else(|| (!state.machine.is_dormant()).then(|| state.machine.dimensions()))
    else {
        return col().key(KEY_NOTCH_ROOT).w_full().h_full();
    };

    let collapsing = state.presentation.is_collapsing() || park_settle.is_some();
    let expanded = state.machine.is_expanded() && !collapsing;
    // The body is present from the first visible grow frame and stays in place while the
    // shell shrinks, so the clip — not a late mount — is the only reveal/exit.
    let body_during_collapse = state.presentation.is_collapsing();
    let show_expanded_body = body_during_collapse
        || (expanded
            && if state.presentation.is_visible() {
                state.presentation.shows_content(reduced_motion)
            } else {
                true
            });
    let show_compact_body = !expanded && !state.presentation.is_visible() && park_settle.is_none();

    // Compact<->expanded crossfade: only a compact-sourced grow, or a collapse landing on
    // the music compact pill, crossfades. The wings stay pinned at their exact steady rect
    // (never inside the flexing core) while the expanded body is leaf-dimmed by the same
    // step; at every progress at least one side is exactly 0, so nothing slides or collides.
    let battery_alert = state.machine.battery().has_active_alert();
    let collapse_to_compact = state.presentation.is_collapsing()
        && state.machine.phase() == NotchPhase::CompactPill
        && !battery_alert;
    let crossfade_applies = (state.presentation.from_compact_pill()
        && (state.presentation.is_priming() || state.presentation.is_growing())
        && !battery_alert)
        || collapse_to_compact;
    let crossfade = if crossfade_applies {
        state
            .presentation
            .crossfade(state.last_now.get(), reduced_motion)
    } else {
        glance_core::presentation::ShellCrossfade {
            compact_opacity: 0.0,
            expanded_opacity: 1.0,
        }
    };

    let top_r = dims.top_corner_radius;
    let bottom_r = dims.bottom_corner_radius;
    let shell_spring = if park_settle.is_some() {
        glance_core::motion::Spring::NONE
    } else if collapsing {
        motion.notch_exit
    } else if expanded {
        motion.notch_enter
    } else {
        motion.compact_pill
    };
    let shell_spring = crate::to_rune_spring(shell_spring);

    let left_shoulder = icons::icon(&icons::NOTCH_SHOULDER_LEFT, top_r, theme::NOTCH_BLACK)
        .key(KEY_NOTCH_SHOULDER_LEFT)
        .motion(shell_spring);

    let right_shoulder = icons::icon(&icons::NOTCH_SHOULDER_RIGHT, top_r, theme::NOTCH_BLACK)
        .key(KEY_NOTCH_SHOULDER_RIGHT)
        .motion(shell_spring);

    let mut core = col()
        .key(KEY_NOTCH_CORE)
        .w(dims.core_width)
        .h(dims.height)
        .fill(theme::NOTCH_BLACK)
        .corners([0.0, 0.0, bottom_r, bottom_r])
        .continuous_corners()
        // A hard rectangular instance clip on the animated core: descendants are clipped to
        // the present shell bounds each frame, with no offscreen layer and no rounded mask.
        .clip_fade(0.0, 0.0, 0.0, 0.0)
        .items_center()
        .motion(shell_spring);

    if expanded {
        core = core.border_sides([0.0, 1.0, 1.0, 1.0], theme::notch::hairline());
    }
    if show_expanded_body {
        let body = expanded_body_frame(
            state,
            motion,
            reduced_motion,
            body_during_collapse,
            crossfade.expanded_opacity,
        );
        core = core.child(body);
    } else if show_compact_body {
        if state.machine.battery().has_active_alert() {
            core = core.child(battery::compact_alert_view(state.machine.battery()));
        } else {
            core = core.child(music::compact_pill_view(state));
        }
    }

    // A neutral drop-ready rim appears for any drag over the notch; only the explicit zone
    // under the pointer receives the strong accent (inside the Shelf/AirDrop slots).
    if expanded && state.machine.drop().is_active() {
        core = core.child(
            el().key(KEY_NOTCH_DROP_READY_RIM)
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .corners([0.0, 0.0, bottom_r, bottom_r])
                .border_sides(
                    [0.0, 1.0, 1.0, 1.0],
                    theme::notch::ink_primary().alpha(theme::notch::DROP_READY_RIM_ALPHA),
                )
                .transition(Transition::none()),
        );
    }

    let mut silhouette = row()
        .key(KEY_NOTCH_SILHOUETTE)
        .items_start()
        .motion(shell_spring);
    if !collapsing {
        silhouette = silhouette
            .hit()
            .on_hover_change(|s: &mut NotchShellState, entered, tx| {
                let event = if entered {
                    PlatformEvent::PointerEnteredNotch
                } else {
                    PlatformEvent::PointerLeftNotch
                };
                s.dispatch(event, tx);
            })
            .on_press_tx(|s: &mut NotchShellState, tx| {
                if !s.machine().is_expanded() {
                    s.dispatch(PlatformEvent::NotchClicked, tx);
                }
            });
    }
    let silhouette = silhouette
        .child(left_shoulder)
        .child(core)
        .child(right_shoulder);

    let mut root = col()
        .key(KEY_NOTCH_ROOT)
        .w_full()
        .h_full()
        .items_center()
        .justify_start()
        .child(silhouette);
    if crossfade_applies
        && crossfade.compact_opacity > 0.0
        && let Some(rect) = state
            .presentation
            .compact_core_rect(NotchDimensions::OVERLAY_CANVAS_WIDTH)
    {
        root = root.child(
            el().key(KEY_NOTCH_COMPACT_FADE_OVERLAY)
                .pin(Some(rect.x), Some(rect.y), None, None)
                .w(rect.width)
                .h(rect.height)
                .transition(Transition::none())
                // Land the wings' entrance at once (presence 1 from the first frame, like
                // the expanded body's `instant_changes` mount below): the crossfade's
                // `dim` alone must drive their opacity, or Rune's default 0.3 s enter
                // fade would multiply it and snap the wings near-invisible at the click.
                .child(music::compact_pill_view(state).instant_changes())
                .dim(crossfade.compact_opacity),
        );
    }
    if expanded {
        root = root.on_window_focus(|s: &mut NotchShellState, focused, tx| {
            if !focused {
                s.dispatch(PlatformEvent::OverlayFocusLost, tx);
            }
        });
    }
    root
}

/// One plain Home/Shelf nav slot. The active slot mounts one matched 1 px glacier underline,
/// so the only tab chrome is a quiet rule rather than a segmented capsule.
struct TabSpec {
    slot_key: &'static str,
    label_key: &'static str,
    count_key: &'static str,
    label: &'static str,
    tab: NotchTab,
}

fn tab_button(spec: &TabSpec, active: bool, count: usize, motion: MotionSpec) -> El {
    let tab = spec.tab;
    let mut label_row = row().items_center().gap(4.0).child(
        text(spec.label)
            .key(spec.label_key)
            .font(theme::body(11.5, if active { 600.0 } else { 500.0 }))
            .color(if active {
                theme::notch::ink_primary()
            } else {
                theme::notch::ink_secondary()
            })
            .transition(Transition::none())
            .single_line(),
    );
    if count > 0 {
        label_row = label_row.child(
            text(count.to_string())
                .key(spec.count_key)
                .font(theme::number(9.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .transition(Transition::none())
                .single_line(),
        );
    }

    let mut slot = col()
        .key(spec.slot_key)
        .h_full()
        .justify_center()
        .gap(2.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SelectTab(tab), tx);
        })
        .child(label_row);

    if active {
        slot = slot.child(
            el().key(KEY_TAB_ACTIVE_UNDERLINE)
                .w_full()
                .h(1.0)
                .fill(theme::notch::accent())
                .matched(KEY_TAB_ACTIVE_UNDERLINE)
                .motion(crate::to_rune_spring(motion.tab_capsule))
                .transition(Transition::none()),
        );
    }
    slot
}

/// The expanded body's fixed target-size frame.
///
/// It is laid out once at the expanded core size and centered inside the animated core, so a
/// growing or shrinking shell only changes how much of it the core's clip reveals. The body
/// never reflows with the shell and never translates horizontally. While collapsing it stays
/// mounted but inert; the shell closes over it.
fn expanded_body_frame(
    state: &NotchShellState,
    motion: MotionSpec,
    reduced_motion: bool,
    inert: bool,
    expanded_opacity: f32,
) -> El {
    let target = NotchDimensions::expanded();
    // The priming frame draws the body 5 pt low; the retarget frame moves it to 0 and the
    // MotionSpec's content_reveal spring lifts it into place. A layout offset (not a presence
    // opacity) keeps this off the offscreen-layer path, and the shell clip does the reveal.
    let reveal_offset = if reduced_motion || !state.presentation.is_priming() {
        0.0
    } else {
        5.0
    };
    let mut body = expanded_body(state, motion);
    if !state.presentation.growth_settled() {
        // While the shell is opening, mount the body's whole first-mount subtree at once.
        // Per-node entrance fades would each need an offscreen opacity layer; the shell's
        // rectangular clip is the only reveal we want. Once settled, normal content motion
        // (tab capsule, calendar selection, controls) animates as usual.
        body = body.instant_changes();
    }
    let mut frame = col()
        .key(KEY_NOTCH_EXPANDED_BODY)
        .w(target.core_width)
        .h(target.height)
        .offset(0.0, reveal_offset)
        .offset_motion(crate::to_rune_spring(motion.content_reveal))
        .transition(Transition::none())
        .child(body);
    if expanded_opacity < 1.0 {
        // Compact crossfade only: leaf-dim every paint (no group layer, no layout change)
        // so the body stays mounted at its fixed rect but invisible until the compact
        // wings have fully faded. Non-crossfade entrances never reach this branch.
        frame = frame.dim(expanded_opacity);
    }
    if inert {
        frame = frame.inert();
    }
    frame
}

fn expanded_body(state: &NotchShellState, motion: MotionSpec) -> El {
    let active_tab = state.machine.active_tab();
    let home_active = active_tab == NotchTab::Home;
    let shelf_active = active_tab == NotchTab::Shelf;

    let tab_home = tab_button(
        &TabSpec {
            slot_key: "tab-home",
            label_key: "tab-home-label",
            count_key: "tab-home-count",
            label: "Now",
            tab: NotchTab::Home,
        },
        home_active,
        0,
        motion,
    );

    let shelf_count = state.machine.shelf().items().len();
    let tab_shelf = tab_button(
        &TabSpec {
            slot_key: "tab-shelf",
            label_key: "tab-shelf-label",
            count_key: "tab-shelf-count",
            label: "Shelf",
            tab: NotchTab::Shelf,
        },
        shelf_active,
        shelf_count,
        motion,
    );

    let nav = row()
        .key("notch-tabs")
        .h_full()
        .items_center()
        .gap(18.0)
        .child(tab_home)
        .child(tab_shelf);

    let settings_btn = el()
        .key(KEY_NOTCH_SETTINGS_BTN)
        .label("Open Settings")
        .size(20.0, 20.0)
        .radius(4.0)
        .hover(theme::notch::ink_primary().alpha(0.06))
        .motion(crate::to_rune_spring(motion.control))
        .press_scale(0.94)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::TrayAction(TrayAction::OpenSettings), tx);
        })
        .child(icons::icon(
            &icons::SETTINGS_GEAR_ICON,
            12.0,
            theme::notch::ink_secondary(),
        ));

    let esc_hint = el()
        .key("notch-esc-hint")
        .h(20.0)
        .px(2.0)
        .radius(3.0)
        .hover(theme::notch::ink_primary().alpha(0.06))
        .motion(crate::to_rune_spring(motion.control))
        .press_scale(0.94)
        .cursor(Cursor::Pointer)
        .center()
        .on_press_tx(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::EscapePressed, tx);
        })
        .child(
            text("esc")
                .font(theme::body(9.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        );

    let header_status = battery::header_pill_view(state.machine.battery()).unwrap_or_else(|| {
        text("Glance")
            .font(theme::body(9.5, 600.0))
            .color(theme::notch::ink_tertiary())
            .single_line()
    });

    let header = row()
        .key(KEY_NOTCH_HEADER)
        .w_full()
        .h(DropLayout::HEADER_HEIGHT)
        .items_center()
        .gap(6.0)
        .child(nav)
        .child(spacer())
        .child(header_status)
        .child(settings_btn)
        .child(esc_hint);

    let content = match active_tab {
        NotchTab::Home => row()
            .key(KEY_NOTCH_CONTENT)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .transition(Transition::none())
            .child(music::expanded_player_view(state))
            .child(
                el().key(KEY_NOTCH_PANE_DIVIDER)
                    .w(1.0)
                    .h_full()
                    .fill(theme::notch::hairline()),
            )
            .child(calendar_strip::view(state)),
        NotchTab::Shelf => shelf::view(state),
    };

    col()
        .key("notch-expanded-inner")
        .w_full()
        .h_full()
        .motion(crate::to_rune_spring(motion.content_reveal))
        .px(DropLayout::CONTENT_PADDING)
        .pt(DropLayout::INNER_TOP_PADDING)
        .pb(DropLayout::INNER_BOTTOM_PADDING)
        .gap(DropLayout::INNER_GAP)
        .transition(Transition::none())
        .child(header)
        .child(hairline(theme::notch::hairline()))
        .child(content)
}
