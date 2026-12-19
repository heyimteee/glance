//! Pure declarative Notch views driven by a `NotchMachine` snapshot (#131).
//!
//! Zero Rune, zero Metal: every phase is a plain keyed [`View`] tree that lays out through the
//! shared Taffy kernel, derives accessibility and focus order from declaration order, and
//! hit-tests its exact concave notch silhouette.

use glance_design::geometry::Insets;
use glance_design::motion::{MotionContext, MotionKind};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{ColorRole, TypeRole, radius_card, radius_control};

use crate::calendar::{CalendarItem, CalendarItemKind, CalendarState};
use crate::config::CompactPillLayout;
use crate::display::{NotchDimensions, NotchGeometry};
use crate::drop::DropZone;
use crate::machine::{NotchMachine, NotchPhase, NotchTab};
use crate::media::{MediaCommand, MediaLabels, MediaState, format_media_time, progress_fraction};
use crate::platform::PlatformEvent;
use crate::share::ShareTarget;
use crate::shelf::{ShelfEntry, ShelfState};
use crate::ui::view::{
    ActionValue, Align, Dim, Justify, LayoutStyle, UiActionEvent, View, VisualStyle,
};

/// Stable live binding key for the compact pill elapsed-time leaf (1 Hz updates).
pub const NOTCH_LIVE_COMPACT_TIME: &str = "notch.live.compact_time";
/// Stable live binding key for the compact pill three-bar synth leaf (30 Hz updates).
pub const NOTCH_LIVE_COMPACT_SYNTH: &str = "notch.live.compact_synth";
/// Stable live binding key for the expanded media elapsed-time leaf.
pub const NOTCH_LIVE_MEDIA_ELAPSED: &str = "notch.live.media_elapsed";
/// Stable live binding key for the expanded media remaining-time leaf.
pub const NOTCH_LIVE_MEDIA_REMAINING: &str = "notch.live.media_remaining";
/// Stable live binding key for the expanded media progress leaf.
pub const NOTCH_LIVE_MEDIA_PROGRESS: &str = "notch.live.media_progress";

const ROOT_KEY: &str = "notch-root";
const ROOT_LABEL: &str = "Glance";

const EXPANDED_PAD_Y: f32 = 8.0;
const EXPANDED_HEADER_HEIGHT: f32 = 24.0;
const EXPANDED_GAP: f32 = 6.0;
const HOME_MEDIA_CARD_HEIGHT: f32 = 88.0;
const HOME_BODY_GAP: f32 = 6.0;
const SHELF_BANNER_HEIGHT: f32 = 18.0;
const SHELF_GAP: f32 = 4.0;
const SHELF_ROW_HEIGHT: f32 = 26.0;
const SHELF_CONTENT_GAP: f32 = 3.0;

/// Pure snapshot input for one declarative Notch view, borrowing live core state.
#[derive(Clone, Copy, Debug)]
pub struct NotchViewInput<'a> {
    pub phase: NotchPhase,
    pub active_tab: NotchTab,
    pub compact_pill_layout: CompactPillLayout,
    pub notch_geometry: NotchGeometry,
    pub media: &'a MediaState,
    pub calendar: &'a CalendarState,
    pub shelf: &'a ShelfState,
    pub drop_active: bool,
    pub drop_zone: Option<DropZone>,
}

impl<'a> NotchViewInput<'a> {
    /// Captures the view input directly from a live [`NotchMachine`].
    pub fn from_machine(machine: &'a NotchMachine) -> Self {
        Self {
            phase: machine.phase(),
            active_tab: machine.active_tab(),
            compact_pill_layout: machine.app_config().compact_pill_layout,
            notch_geometry: machine.geometry(),
            media: machine.media(),
            calendar: machine.calendar(),
            shelf: machine.shelf(),
            drop_active: machine.drop().is_active(),
            drop_zone: machine.drop().zone(),
        }
    }
}

/// Builds the pure declarative view for one Notch phase/tab snapshot.
pub fn notch_view(input: &NotchViewInput<'_>, motion: &MotionContext) -> View {
    match input.phase {
        NotchPhase::DeepDormant | NotchPhase::WarmDormant => dormant_view(input, motion),
        NotchPhase::CompactPill => compact_view(input, motion),
        NotchPhase::ExpandedNotch => expanded_view(input, motion),
    }
}

/// Maps a typed declarative Notch UI action to the typed core [`PlatformEvent`] it dispatches.
///
/// Actions with no exact existing `PlatformEvent` variant return `None`; Shelf clear maps to
/// the closest existing `RemoveShelfSelection` event.
pub fn notch_action_to_event(event: &UiActionEvent) -> Option<PlatformEvent> {
    let action = event.action.as_str();
    match action {
        "notch.tab.home" => Some(PlatformEvent::SelectTab(NotchTab::Home)),
        "notch.tab.shelf" => Some(PlatformEvent::SelectTab(NotchTab::Shelf)),
        "notch.media.play_pause" => {
            let command = match &event.value {
                ActionValue::Bool(true) => MediaCommand::Play,
                ActionValue::Bool(false) => MediaCommand::Pause,
                _ => MediaCommand::PlayPause,
            };
            Some(media_transport(command))
        }
        "notch.media.play" => Some(media_transport(MediaCommand::Play)),
        "notch.media.pause" => Some(media_transport(MediaCommand::Pause)),
        "notch.media.previous" => Some(media_transport(MediaCommand::PreviousTrack)),
        "notch.media.next" => Some(media_transport(MediaCommand::NextTrack)),
        "notch.media.shuffle" => Some(media_transport(MediaCommand::ToggleShuffle)),
        "notch.media.repeat" => Some(media_transport(MediaCommand::CycleRepeat)),
        "notch.shelf.clear" | "notch.shelf.remove_selected" => {
            Some(PlatformEvent::RemoveShelfSelection)
        }
        "notch.shelf.copy" => Some(PlatformEvent::ShelfCopyRequested),
        "notch.shelf.preview" => Some(PlatformEvent::ShelfQuickLookRequested),
        _ => map_prefixed_action(action, &event.value),
    }
}

fn media_transport(command: MediaCommand) -> PlatformEvent {
    PlatformEvent::MediaTransport {
        command,
        now_secs: 0.0,
    }
}

fn map_prefixed_action(action: &str, value: &ActionValue) -> Option<PlatformEvent> {
    if let Some(id) = nonempty_suffix(action, "notch.calendar.reminder.") {
        return Some(PlatformEvent::ToggleReminder { id: id.to_owned() });
    }
    if let Some(id) = nonempty_suffix(action, "notch.shelf.select.") {
        return Some(PlatformEvent::SelectShelfItem { id: id.to_owned() });
    }
    if let Some(id) = nonempty_suffix(action, "notch.shelf.remove.") {
        return Some(PlatformEvent::RemoveShelfItem { id: id.to_owned() });
    }
    if let Some(id) = nonempty_suffix(action, "notch.shelf.reveal.") {
        return Some(PlatformEvent::RevealShelfItem { id: id.to_owned() });
    }
    if nonempty_suffix(action, "notch.shelf.copy.").is_some() {
        return Some(PlatformEvent::ShelfCopyRequested);
    }
    if nonempty_suffix(action, "notch.shelf.preview.").is_some() {
        return Some(PlatformEvent::ShelfQuickLookRequested);
    }
    if let Some(id) = nonempty_suffix(action, "notch.shelf.share.") {
        let target = match value {
            ActionValue::Index(1) => ShareTarget::SystemShare,
            _ => ShareTarget::AirDrop,
        };
        return Some(PlatformEvent::ShareShelfItem {
            id: id.to_owned(),
            anchor: None,
            target,
        });
    }
    None
}

fn nonempty_suffix<'a>(action: &'a str, prefix: &str) -> Option<&'a str> {
    action
        .strip_prefix(prefix)
        .filter(|suffix| !suffix.trim().is_empty())
}

fn shape_dims(dims: NotchDimensions) -> NotchShapeDims {
    NotchShapeDims {
        core_width: dims.core_width,
        height: dims.height,
        top_corner_radius: dims.top_corner_radius,
        bottom_corner_radius: dims.bottom_corner_radius,
    }
}

fn attach_motion(mut view: View, kind: MotionKind, motion: &MotionContext) -> View {
    let spec = kind.spec(motion);
    if spec.duration.is_finite() && spec.duration > 0.0 && spec.travel_scale.is_finite() {
        view.visual.motion = Some(kind);
    }
    view
}

fn shell_visual(dims: NotchDimensions) -> VisualStyle {
    VisualStyle::default()
        .bg(ColorRole::Surface)
        .fg(ColorRole::Ink)
        .border(ColorRole::Border)
        .shape(Shape::NotchSilhouette(shape_dims(dims)))
}

fn button_visual(active: bool) -> VisualStyle {
    VisualStyle::default()
        .bg(if active {
            ColorRole::Accent
        } else {
            ColorRole::SurfaceRaised
        })
        .fg(if active {
            ColorRole::AccentInk
        } else {
            ColorRole::Ink
        })
        .border(ColorRole::Border)
        .shape(Shape::RoundedRect {
            radius: radius_control(),
        })
        .type_role(TypeRole::Label)
}

fn media_elapsed(media: &MediaState) -> f64 {
    let value = media.clock().elapsed_at(0.0);
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn media_duration(media: &MediaState) -> f64 {
    media
        .track()
        .map(|track| track.duration_secs)
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .unwrap_or(0.0)
}

fn media_remaining(media: &MediaState) -> f64 {
    (media_duration(media) - media_elapsed(media)).max(0.0)
}

fn media_progress(media: &MediaState) -> f32 {
    progress_fraction(media_elapsed(media), media_duration(media))
}

fn dormant_view(input: &NotchViewInput<'_>, motion: &MotionContext) -> View {
    let dims = NotchDimensions::closed(input.notch_geometry);
    let root = View::group(ROOT_KEY, ROOT_LABEL)
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Px(dims.total_width()))
                .height(Dim::Px(dims.height))
                .clip(true),
        )
        .with_visual(shell_visual(dims));
    attach_motion(root, MotionKind::NotchExit, motion)
}

fn compact_view(input: &NotchViewInput<'_>, motion: &MotionContext) -> View {
    let dims =
        NotchDimensions::compact_pill_for_layout(input.notch_geometry, input.compact_pill_layout);
    let minimal = input.compact_pill_layout == CompactPillLayout::Minimal;
    let wing_width = ((dims.core_width - input.notch_geometry.width) * 0.5).max(0.0);
    let pad_y = ((dims.height - 24.0) * 0.5).clamp(2.0, 6.0);
    let inner_height = (dims.height - 2.0 * pad_y).max(1.0);
    let horizontal_pad = dims.top_corner_radius;
    let root = View::group(ROOT_KEY, ROOT_LABEL)
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .justify(Justify::SpaceBetween)
                .padding(Insets {
                    top: pad_y,
                    right: horizontal_pad,
                    bottom: pad_y,
                    left: horizontal_pad,
                })
                .width(Dim::Px(dims.total_width()))
                .height(Dim::Px(dims.height))
                .clip(true),
        )
        .with_visual(shell_visual(dims));
    let root = attach_motion(root, MotionKind::CompactPill, motion);
    if wing_width <= 0.0 {
        return root;
    }

    let track = input.media.track();
    let (title, artist, artwork_id) = match track {
        Some(track) => {
            let labels = MediaLabels::from_track(track);
            let artwork = track
                .artwork_key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .unwrap_or("glyph:music-note")
                .to_owned();
            (labels.compact_title, labels.subtitle, artwork)
        }
        None => (
            String::from("Nothing Playing"),
            String::from("No active player"),
            String::from("glyph:music-note"),
        ),
    };

    let artwork = View::image(
        "notch-compact-artwork",
        format!("Album artwork for {title}"),
        artwork_id,
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(24.0))
            .height(Dim::Px(24.0))
            .shrink(0.0),
    )
    .with_visual(
        VisualStyle::default()
            .bg(ColorRole::Background)
            .fg(ColorRole::Ink)
            .border(ColorRole::Border)
            .shape(Shape::RoundedRect { radius: 4.0 }),
    );

    let mut left = View::group("notch-compact-left", "Compact left wing")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .gap(if minimal { 2.0 } else { 4.0 })
                .width(Dim::Px(wing_width))
                .height(Dim::Px(inner_height))
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::SurfaceRaised)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_control(),
                }),
        )
        .with_child(artwork);
    if !minimal {
        let title_view = View::text("notch-compact-title", title)
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(12.0)),
            )
            .with_visual(
                VisualStyle::default()
                    .fg(ColorRole::Ink)
                    .type_role(TypeRole::Caption),
            );
        let artist_view = View::text("notch-compact-artist", artist)
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(10.0)),
            )
            .with_visual(
                VisualStyle::default()
                    .fg(ColorRole::InkMuted)
                    .type_role(TypeRole::Caption),
            );
        let copy = View::group("notch-compact-copy", "Compact track copy")
            .with_layout(
                LayoutStyle::column()
                    .gap(1.0)
                    .grow(1.0)
                    .shrink(1.0)
                    .min_width(Dim::Px(0.0))
                    .height(Dim::Px(inner_height))
                    .justify(Justify::Center)
                    .clip(true),
            )
            .with_child(title_view)
            .with_child(artist_view);
        left = left.with_child(copy);
    }

    let elapsed = media_elapsed(input.media);
    let time = View::live_text(
        "notch-compact-time",
        NOTCH_LIVE_COMPACT_TIME,
        "Elapsed time",
        format_media_time(elapsed),
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(if minimal { 24.0 } else { 44.0 }))
            .height(Dim::Px(14.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::InkMuted)
            .type_role(TypeRole::Caption),
    );
    let synth = View::live_synth(
        "notch-compact-synth",
        NOTCH_LIVE_COMPACT_SYNTH,
        "Synth Bars",
        [0.25, 0.5, 0.75],
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(if minimal { 16.0 } else { 20.0 }))
            .height(Dim::Px(16.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::Accent)
            .type_role(TypeRole::Caption),
    );
    let right = View::group("notch-compact-right", "Compact right wing")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .justify(Justify::End)
                .gap(if minimal { 2.0 } else { 4.0 })
                .width(Dim::Px(wing_width))
                .height(Dim::Px(inner_height))
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::SurfaceRaised)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_control(),
                }),
        )
        .with_child(time)
        .with_child(synth);

    root.with_child(left).with_child(right)
}

fn expanded_view(input: &NotchViewInput<'_>, motion: &MotionContext) -> View {
    let dims = NotchDimensions::expanded();
    let body_height =
        (dims.height - 2.0 * EXPANDED_PAD_Y - EXPANDED_HEADER_HEIGHT - EXPANDED_GAP).max(1.0);
    let root = View::group(ROOT_KEY, ROOT_LABEL)
        .with_layout(
            LayoutStyle::column()
                .gap(EXPANDED_GAP)
                .padding(Insets {
                    top: EXPANDED_PAD_Y,
                    right: dims.top_corner_radius,
                    bottom: EXPANDED_PAD_Y,
                    left: dims.top_corner_radius,
                })
                .width(Dim::Px(dims.total_width()))
                .height(Dim::Px(dims.height))
                .clip(true),
        )
        .with_visual(shell_visual(dims));
    let root = attach_motion(root, MotionKind::NotchEnter, motion);
    let header = expanded_header(input, motion);
    let body = match input.active_tab {
        NotchTab::Home => home_body(input, body_height),
        NotchTab::Shelf => shelf_body(input, body_height),
    };
    root.with_child(header).with_child(body)
}

fn expanded_header(input: &NotchViewInput<'_>, motion: &MotionContext) -> View {
    let tabs = View::group("notch-tabs", "Notch tabs")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .gap(6.0)
                .width(Dim::Px(170.0))
                .height(Dim::Px(EXPANDED_HEADER_HEIGHT)),
        )
        .with_child(tab_button(
            "notch-tab-home",
            "Home",
            "notch.tab.home",
            input.active_tab == NotchTab::Home,
            motion,
        ))
        .with_child(tab_button(
            "notch-tab-shelf",
            "Shelf",
            "notch.tab.shelf",
            input.active_tab == NotchTab::Shelf,
            motion,
        ));
    let mut header = View::group("notch-header", "Notch header")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .justify(Justify::SpaceBetween)
                .gap(8.0)
                .width(Dim::Fill)
                .height(Dim::Px(EXPANDED_HEADER_HEIGHT)),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Background)
                .fg(ColorRole::Ink),
        )
        .with_child(tabs);
    if input.active_tab == NotchTab::Shelf && !input.shelf.is_empty() {
        let clear = View::button("notch-shelf-clear", "Clear Shelf", "notch.shelf.clear")
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Px(88.0))
                    .height(Dim::Px(22.0)),
            )
            .with_visual(button_visual(false));
        header = header.with_child(clear);
    }
    header
}

fn tab_button(key: &str, label: &str, action: &str, active: bool, motion: &MotionContext) -> View {
    let button = View::button(key, label, action)
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(82.0))
                .height(Dim::Px(EXPANDED_HEADER_HEIGHT)),
        )
        .with_visual(button_visual(active));
    if active {
        attach_motion(button, MotionKind::TabCapsule, motion)
    } else {
        button
    }
}

fn home_body(input: &NotchViewInput<'_>, body_height: f32) -> View {
    let calendar_height = (body_height - HOME_MEDIA_CARD_HEIGHT - HOME_BODY_GAP).max(1.0);
    View::group("notch-tab-body", "Home")
        .with_layout(
            LayoutStyle::column()
                .gap(HOME_BODY_GAP)
                .width(Dim::Fill)
                .height(Dim::Px(body_height))
                .clip(true),
        )
        .with_child(media_card(input))
        .with_child(calendar_strip(input, calendar_height))
}

fn media_card(input: &NotchViewInput<'_>) -> View {
    let track = input.media.track();
    let (title, artist) = match track {
        Some(track) => {
            let labels = MediaLabels::from_track(track);
            (labels.expanded_title, labels.subtitle)
        }
        None => (
            String::from("Nothing Playing"),
            String::from("No active player"),
        ),
    };
    let artwork_id = track
        .and_then(|track| track.artwork_key.as_deref())
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .unwrap_or("glyph:music-note")
        .to_owned();
    let artwork = View::image(
        "notch-media-artwork",
        format!("Album artwork for {title}"),
        artwork_id,
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(56.0))
            .height(Dim::Px(56.0))
            .shrink(0.0),
    )
    .with_visual(
        VisualStyle::default()
            .bg(ColorRole::Background)
            .fg(ColorRole::Ink)
            .border(ColorRole::Border)
            .shape(Shape::RoundedRect { radius: 8.0 }),
    );

    let elapsed = media_elapsed(input.media);
    let remaining = media_remaining(input.media);
    let progress = media_progress(input.media);
    let title_view = View::text("notch-media-title", title.clone())
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Fill)
                .height(Dim::Px(16.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::Ink)
                .type_role(TypeRole::Heading),
        );
    let artist_view = View::text("notch-media-artist", artist)
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Fill)
                .height(Dim::Px(12.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::InkMuted)
                .type_role(TypeRole::Caption),
        );

    let elapsed_view = View::live_text(
        "notch-media-elapsed",
        NOTCH_LIVE_MEDIA_ELAPSED,
        "Elapsed time",
        format_media_time(elapsed),
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(48.0))
            .height(Dim::Px(12.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::InkMuted)
            .type_role(TypeRole::Caption),
    );
    let remaining_view = View::live_text(
        "notch-media-remaining",
        NOTCH_LIVE_MEDIA_REMAINING,
        "Remaining time",
        format_media_time(remaining),
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(48.0))
            .height(Dim::Px(12.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::InkMuted)
            .type_role(TypeRole::Caption),
    );
    let progress_view = View::live_progress(
        "notch-media-progress",
        NOTCH_LIVE_MEDIA_PROGRESS,
        "Playback progress",
        progress,
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(160.0))
            .height(Dim::Px(8.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::Accent)
            .type_role(TypeRole::Caption),
    );
    let live_row = View::group("notch-media-live", "Playback times")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .gap(4.0)
                .width(Dim::Fill)
                .height(Dim::Px(12.0)),
        )
        .with_child(elapsed_view)
        .with_child(remaining_view)
        .with_child(progress_view);

    let has_track = track.is_some();
    let shuffle_known = track.is_some_and(|track| track.shuffle_known());
    let repeat_known = track.is_some_and(|track| track.repeat_known());
    let play_label = if input.media.is_playing() {
        "Pause"
    } else {
        "Play"
    };
    let controls = View::group("notch-media-controls", "Media controls")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .gap(4.0)
                .width(Dim::Fill)
                .height(Dim::Px(22.0)),
        )
        .with_child(media_button(
            "notch-media-prev",
            "Previous Track",
            "notch.media.previous",
            has_track,
        ))
        .with_child(media_button(
            "notch-media-play-pause",
            play_label,
            "notch.media.play_pause",
            has_track,
        ))
        .with_child(media_button(
            "notch-media-next",
            "Next Track",
            "notch.media.next",
            has_track,
        ))
        .with_child(media_button(
            "notch-media-shuffle",
            "Shuffle",
            "notch.media.shuffle",
            has_track && shuffle_known,
        ))
        .with_child(media_button(
            "notch-media-repeat",
            "Repeat",
            "notch.media.repeat",
            has_track && repeat_known,
        ));

    let info = View::group("notch-media-info", "Now Playing")
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0))
                .height(Dim::Px(76.0))
                .clip(true),
        )
        .with_child(title_view)
        .with_child(artist_view)
        .with_child(live_row)
        .with_child(controls);
    View::group("notch-media-card", "Now Playing")
        .with_layout(
            LayoutStyle::row()
                .align(Align::Center)
                .gap(10.0)
                .padding(Insets::uniform(6.0))
                .width(Dim::Fill)
                .height(Dim::Px(HOME_MEDIA_CARD_HEIGHT))
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::SurfaceRaised)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_card(),
                }),
        )
        .with_child(artwork)
        .with_child(info)
}

fn media_button(key: &str, label: &str, action: &str, visible: bool) -> View {
    View::button(key, label, action)
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(52.0))
                .height(Dim::Px(22.0)),
        )
        .with_visual(button_visual(false).visible(visible))
}

fn calendar_strip(input: &NotchViewInput<'_>, height: f32) -> View {
    let bucket = input.calendar.selected_day_bucket();
    let day_label = bucket
        .map(|bucket| {
            let weekday = bucket.weekday_label().trim();
            let date = bucket.date_label().trim();
            match (weekday.is_empty(), date.is_empty()) {
                (false, false) => format!("{weekday} {date}"),
                (false, true) => weekday.to_owned(),
                (true, false) => date.to_owned(),
                (true, true) => String::from("Today"),
            }
        })
        .unwrap_or_else(|| String::from("Today"));
    let day_view = View::text("notch-calendar-day", day_label)
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Fill)
                .height(Dim::Px(12.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::InkMuted)
                .type_role(TypeRole::Caption),
        );
    let strip = View::group("notch-calendar-strip", "Calendar")
        .with_layout(
            LayoutStyle::column()
                .gap(2.0)
                .padding(Insets::xy(4.0, 3.0))
                .width(Dim::Fill)
                .height(Dim::Px(height))
                .clip(true),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::SurfaceRaised)
                .fg(ColorRole::Ink)
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect {
                    radius: radius_control(),
                }),
        )
        .with_child(day_view);
    match bucket {
        Some(bucket) if !bucket.items().is_empty() => {
            let mut strip = strip;
            for (index, item) in bucket.items().iter().take(2).enumerate() {
                strip = strip.with_child(calendar_row(index, item, bucket.utc_offset_secs()));
            }
            strip
        }
        _ => {
            let empty = View::text("notch-calendar-empty", "No events")
                .with_layout(
                    LayoutStyle::default()
                        .width(Dim::Fill)
                        .height(Dim::Px(14.0)),
                )
                .with_visual(
                    VisualStyle::default()
                        .fg(ColorRole::InkSubtle)
                        .type_role(TypeRole::Caption),
                );
            strip.with_child(empty)
        }
    }
}

fn calendar_row(index: usize, item: &CalendarItem, utc_offset_secs: i32) -> View {
    let title = if item.title.trim().is_empty() {
        String::from("Untitled")
    } else {
        item.title.clone()
    };
    let time = View::text(
        format!("notch-calendar-time-{index}"),
        item.start_time_label(utc_offset_secs),
    )
    .with_layout(
        LayoutStyle::default()
            .width(Dim::Px(38.0))
            .height(Dim::Px(12.0)),
    )
    .with_visual(
        VisualStyle::default()
            .fg(ColorRole::InkMuted)
            .type_role(TypeRole::Caption),
    );
    let title_view = View::text(format!("notch-calendar-title-{index}"), title.clone())
        .with_layout(
            LayoutStyle::default()
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0))
                .height(Dim::Px(12.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(ColorRole::Ink)
                .type_role(TypeRole::Caption),
        );
    let row = View::group(
        format!("notch-calendar-row-{index}"),
        format!("Calendar item {title}"),
    )
    .with_layout(
        LayoutStyle::row()
            .align(Align::Center)
            .gap(4.0)
            .width(Dim::Fill)
            .height(Dim::Px(13.0))
            .clip(true),
    )
    .with_visual(
        VisualStyle::default()
            .bg(ColorRole::SurfaceRaised)
            .fg(ColorRole::Ink),
    )
    .with_child(time)
    .with_child(title_view);
    if let CalendarItemKind::Reminder { completed } = item.kind {
        let toggle = View::toggle(
            format!("notch-calendar-reminder-{index}"),
            format!("Toggle reminder {title}"),
            completed,
            format!("notch.calendar.reminder.{}", item.id),
        )
        .with_layout(
            LayoutStyle::default()
                .width(Dim::Px(22.0))
                .height(Dim::Px(12.0)),
        )
        .with_visual(
            VisualStyle::default()
                .bg(if completed {
                    ColorRole::Accent
                } else {
                    ColorRole::Surface
                })
                .fg(if completed {
                    ColorRole::AccentInk
                } else {
                    ColorRole::Ink
                })
                .border(ColorRole::Border)
                .shape(Shape::RoundedRect { radius: 4.0 })
                .type_role(TypeRole::Label),
        );
        row.with_child(toggle)
    } else {
        row
    }
}

fn shelf_body(input: &NotchViewInput<'_>, body_height: f32) -> View {
    let mut body = View::group("notch-tab-body", "Shelf").with_layout(
        LayoutStyle::column()
            .gap(SHELF_GAP)
            .width(Dim::Fill)
            .height(Dim::Px(body_height))
            .clip(true),
    );
    let mut available = body_height;
    if input.drop_active {
        let message = match input.drop_zone {
            Some(DropZone::Shelf) => "Drop to stage on Shelf",
            Some(DropZone::AirDrop) => "Drop to send via AirDrop",
            None => "Drop files to stage",
        };
        let banner = View::text("notch-drop-banner", message)
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(SHELF_BANNER_HEIGHT)),
            )
            .with_visual(
                VisualStyle::default()
                    .bg(ColorRole::Accent)
                    .fg(ColorRole::AccentInk)
                    .type_role(TypeRole::Label),
            );
        body = body.with_child(banner);
        available = (body_height - SHELF_BANNER_HEIGHT - SHELF_GAP).max(1.0);
    }
    if input.shelf.is_empty() {
        let empty = View::group("notch-shelf-empty", "Shelf is empty")
            .with_layout(
                LayoutStyle::column()
                    .align(Align::Center)
                    .justify(Justify::Center)
                    .gap(2.0)
                    .width(Dim::Fill)
                    .height(Dim::Px(available)),
            )
            .with_visual(
                VisualStyle::default()
                    .bg(ColorRole::SurfaceRaised)
                    .fg(ColorRole::Ink)
                    .border(ColorRole::Border)
                    .shape(Shape::RoundedRect {
                        radius: radius_control(),
                    }),
            )
            .with_child(
                View::text("notch-shelf-empty-title", "Shelf is empty")
                    .with_layout(
                        LayoutStyle::default()
                            .width(Dim::Fill)
                            .height(Dim::Px(16.0)),
                    )
                    .with_visual(
                        VisualStyle::default()
                            .fg(ColorRole::Ink)
                            .type_role(TypeRole::Heading),
                    ),
            )
            .with_child(
                View::text("notch-shelf-empty-hint", "Copy files or drop them here")
                    .with_layout(
                        LayoutStyle::default()
                            .width(Dim::Fill)
                            .height(Dim::Px(12.0)),
                    )
                    .with_visual(
                        VisualStyle::default()
                            .fg(ColorRole::InkMuted)
                            .type_role(TypeRole::Caption),
                    ),
            );
        return body.with_child(empty);
    }
    let rows: Vec<View> = input
        .shelf
        .visible_items()
        .iter()
        .take(4)
        .enumerate()
        .map(|(index, entry)| shelf_row(index, entry, input.shelf.is_selected(entry.id())))
        .collect();
    let content = View::group("notch-shelf-content", "Shelf Items")
        .with_layout(
            LayoutStyle::column()
                .gap(SHELF_CONTENT_GAP)
                .width(Dim::Fill)
                .height(Dim::Px(available))
                .clip(true),
        )
        .with_children(rows);
    body.with_child(content)
}

fn shelf_row(index: usize, entry: &ShelfEntry, selected: bool) -> View {
    let raw_name = entry.display_name().trim();
    let name = if raw_name.is_empty() {
        String::from("Untitled")
    } else {
        raw_name.to_owned()
    };
    let id = entry.id();
    let name_view = View::text(format!("notch-shelf-name-{index}"), name.clone())
        .with_layout(
            LayoutStyle::default()
                .grow(1.0)
                .shrink(1.0)
                .min_width(Dim::Px(0.0))
                .height(Dim::Px(14.0)),
        )
        .with_visual(
            VisualStyle::default()
                .fg(if selected {
                    ColorRole::AccentInk
                } else {
                    ColorRole::Ink
                })
                .type_role(TypeRole::Caption),
        );
    let mut row = View::group(
        format!("notch-shelf-item-{index}"),
        format!("Shelf item {name}"),
    )
    .with_layout(
        LayoutStyle::row()
            .align(Align::Center)
            .gap(3.0)
            .padding(Insets::xy(4.0, 2.0))
            .width(Dim::Fill)
            .height(Dim::Px(SHELF_ROW_HEIGHT))
            .clip(true),
    )
    .with_visual(
        VisualStyle::default()
            .bg(if selected {
                ColorRole::Accent
            } else {
                ColorRole::SurfaceRaised
            })
            .fg(if selected {
                ColorRole::AccentInk
            } else {
                ColorRole::Ink
            })
            .border(ColorRole::Border)
            .shape(Shape::RoundedRect { radius: 6.0 }),
    )
    .with_value(if selected { "Selected" } else { "Not selected" })
    .with_child(name_view);
    for (slug, verb) in [
        ("select", "Select"),
        ("copy", "Copy"),
        ("reveal", "Reveal"),
        ("share", "Share"),
        ("preview", "Preview"),
        ("remove", "Remove"),
    ] {
        let action = format!("notch.shelf.{slug}.{id}");
        let label = format!("{verb} {name}");
        let button = View::button(format!("notch-shelf-{slug}-{index}"), label, action)
            .with_layout(
                LayoutStyle::default()
                    .width(Dim::Px(44.0))
                    .height(Dim::Px(18.0)),
            )
            .with_visual(
                VisualStyle::default()
                    .bg(ColorRole::Surface)
                    .fg(if selected && slug == "remove" {
                        ColorRole::Danger
                    } else {
                        ColorRole::Ink
                    })
                    .border(ColorRole::Border)
                    .shape(Shape::RoundedRect { radius: 4.0 })
                    .type_role(TypeRole::Label),
            );
        row = row.with_child(button);
    }
    row
}
