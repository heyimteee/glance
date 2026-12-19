//! Expanded Shelf tab: a full-height AirDrop drop column on the left and a 400 pt tray on the
//! right with four 88 pt tiles per page. The tray keeps the count/paging/share header from #39;
//! tiles show a bounded 38 pt thumbnail (or category glyph), title and subtitle. Text entries
//! render a text tile from their bounded first line, never the full snippet.
//!
//! Native drag-out (files as file URLs, text as plain text), System Share, AirDrop, right-click
//! context menus, selection/transient paste highlight and auto-close fencing are preserved. The
//! view strictly avoids blur passes and opacity transitions so Rune never allocates per-frame
//! `Rgba16Float` offscreen layers during spring motion.

use glance_core::drop::{DropLayout, DropZone};
use glance_core::platform::PlatformEvent;
use glance_core::share::{ShareAnchor, ShareOutcome, ShareTarget};
use glance_core::shelf::{SHELF_TEXT_MAX_BYTES, ShelfEntry, ShelfFileCategory, ThumbnailImage};
use rune::{
    Align, Color, Cursor, DragImage, DragItem, El, Icon, PointerButton, PopupItem, PopupMenu,
    SurfaceFit, Transition, col, el, memo, row, spacer, text,
};

use crate::notch_shell::{KEY_NOTCH_CONTENT, NotchShellState};
use crate::{icons, theme};

/// Left-column interactive AirDrop drop-target & quick-send key.
pub const KEY_AIRDROP_SLOT: &str = "slot-airdrop";
pub const KEY_AIRDROP_DROP_BADGE: &str = "airdrop-drop-badge";
pub const KEY_AIRDROP_DROP_ERROR: &str = "airdrop-drop-error";
pub const KEY_AIRDROP_STATUS_BADGE: &str = "airdrop-status-badge";
pub const KEY_AIRDROP_SEND_STAGED: &str = "airdrop-send-staged";
/// Right-column File Shelf tray drop-target key.
pub const KEY_SHELF_SLOT: &str = "slot-shelf";
pub const KEY_SHELF_HEADER: &str = "shelf-header";
pub const KEY_SHELF_EMPTY: &str = "shelf-empty";
pub const KEY_SHELF_GRID: &str = "shelf-grid";
pub const KEY_SHELF_DROP_BADGE: &str = "shelf-drop-badge";
pub const KEY_SHELF_DROP_ERROR: &str = "shelf-drop-error";
pub const KEY_SHELF_SHARE_ALL: &str = "shelf-share-all";
pub const KEY_SHELF_SELECTION_COUNT: &str = "shelf-selection-count";
pub const KEY_SHELF_PAGE_PREV: &str = "shelf-page-prev";
pub const KEY_SHELF_PAGE_NEXT: &str = "shelf-page-next";

/// Shared geometry of the expanded Shelf tray's four-tile grid.
///
/// The Rune layout and the window-wide press hit test both read these values, so a tile's
/// visual bounds and its press target cannot drift. There is deliberately no second copy of
/// the tile width or tray padding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShelfTrayMetrics {
    /// Width of one tile inside the 400 pt tray.
    pub tile_width: f32,
    /// Horizontal gap between tray tiles.
    pub tile_gap: f32,
    /// Horizontal padding inside the Shelf tray.
    pub pad_x: f32,
    /// Vertical padding inside the Shelf tray.
    pub pad_y: f32,
    /// Height of the tray's count/paging header row.
    pub header_height: f32,
    /// Gap between the tray header and the tile grid.
    pub section_gap: f32,
}

impl ShelfTrayMetrics {
    /// The shipping tray's metrics.
    pub const STANDARD: Self = Self {
        tile_width: 88.0,
        tile_gap: 8.0,
        pad_x: 12.0,
        pad_y: 8.0,
        header_height: 14.0,
        section_gap: 6.0,
    };

    /// Distance from one tile's leading edge to the next.
    pub const fn pitch(self) -> f32 {
        self.tile_width + self.tile_gap
    }

    /// Tray-local origin of the tile grid (below the header and its section gap).
    pub const fn grid_origin(self) -> (f32, f32) {
        (
            self.pad_x,
            self.pad_y + self.header_height + self.section_gap,
        )
    }

    /// Height of the tile grid for a tray of `tray_height`.
    pub fn grid_height(self, tray_height: f32) -> f32 {
        (tray_height - 2.0 * self.pad_y - self.header_height - self.section_gap).max(0.0)
    }

    /// Which tile column contains a tray-local point, if any.
    ///
    /// This is the single hit-test used by the tray's window-wide press observer; the render
    /// path lays tiles out from the same fields.
    pub fn tile_index_at(self, x: f32, y: f32, tray_height: f32) -> Option<usize> {
        let (origin_x, origin_y) = self.grid_origin();
        let grid_x = x - origin_x;
        let grid_y = y - origin_y;
        if grid_x < 0.0 || grid_y < 0.0 || grid_y > self.grid_height(tray_height) {
            return None;
        }
        let pitch = self.pitch();
        let column = (grid_x / pitch).floor() as usize;
        if grid_x - column as f32 * pitch > self.tile_width {
            return None;
        }
        Some(column)
    }
}

/// Bounded preview side inside a tile.
const TILE_PREVIEW: f32 = 38.0;

/// Hairline accent for the currently selected Shelf tile.
const SELECTED_TILE_ACCENT_ALPHA: f32 = theme::notch::TILE_SELECTED_BORDER_ALPHA;
/// Stronger hairline accent for tiles staged by the latest paste (cleared on selection).
const HIGHLIGHTED_TILE_ACCENT_ALPHA: f32 = theme::notch::TILE_HIGHLIGHTED_BORDER_ALPHA;

pub fn shelf_item_key(id: &str) -> String {
    format!("shelf-item-{id}")
}

pub fn shelf_thumb_key(id: &str) -> String {
    format!("shelf-thumb-{id}")
}

pub fn shelf_item_icon_key(id: &str) -> String {
    format!("shelf-item-icon-{id}")
}

pub fn shelf_item_name_key(id: &str) -> String {
    format!("shelf-item-name-{id}")
}

pub fn shelf_item_detail_key(id: &str) -> String {
    format!("shelf-item-detail-{id}")
}

/// Element key of the offline badge over one Shelf tile.
pub fn shelf_item_offline_key(id: &str) -> String {
    format!("shelf-item-offline-{id}")
}

/// Builds the native drag payload for one Shelf entry.
///
/// Files keep the real `public.file-url` + `public.url` representations (with the bounded
/// thumbnail preview when available). Rune's drag pasteboard adds the bare path as the plain
/// text fallback for targets that cannot take a file URL; `DragItem::text` is deliberately not
/// set here, so a file-aware app never receives a path string instead of the file. Drags are
/// copy-only: the original Shelf entry and the file on disk are never moved or deleted.
///
/// An offline file has no readable payload and returns `None`, so no drag begins. Text snippets
/// drag as plain text and never carry a path or generate a thumbnail.
pub fn shelf_drag_item(entry: &ShelfEntry, thumbnail: Option<&ThumbnailImage>) -> Option<DragItem> {
    match entry {
        ShelfEntry::File(file) => {
            if file.is_offline() {
                return None;
            }
            let mut drag = DragItem::new().file(file.outgoing_path());
            if let Some(thumb) = thumbnail
                && let Some(img) = DragImage::rgba(thumb.width, thumb.height, &thumb.rgba)
            {
                drag = drag.image(img.size(48.0, 48.0));
            }
            Some(drag)
        }
        ShelfEntry::Text(text) => Some(DragItem::new().text(&text.text)),
    }
}

/// Builds the native drag payload for a multi-selection.
///
/// Every selected file rides as a real file URL (`DragItem::file` is repeatable; macOS writes
/// one pasteboard item per file). Selected text snippets are joined with newlines into Rune's
/// single plain-text field, bounded to the Shelf text cap so one enormous selection cannot build
/// an unbounded pasteboard payload. The originals are only referenced, never moved or deleted.
pub fn shelf_selection_drag_item<'a>(
    entries: impl IntoIterator<Item = &'a ShelfEntry>,
    thumbnail: Option<&ThumbnailImage>,
) -> Option<DragItem> {
    let entries: Vec<&ShelfEntry> = entries.into_iter().collect();
    match entries.as_slice() {
        [] => None,
        [entry] => shelf_drag_item(entry, thumbnail),
        _ => {
            let mut drag = DragItem::new();
            let mut has_file = false;
            let mut texts: Vec<&str> = Vec::new();
            for entry in entries {
                match entry {
                    ShelfEntry::File(file) if !file.is_offline() => {
                        drag = drag.file(file.outgoing_path());
                        has_file = true;
                    }
                    ShelfEntry::File(_) => {}
                    ShelfEntry::Text(text) => texts.push(text.text.as_str()),
                }
            }
            if let Some(text) = join_selection_texts(texts) {
                drag = drag.text(text);
            }
            if !has_file && drag.plain_text().is_none() {
                return None;
            }
            if let Some(thumb) = thumbnail
                && let Some(img) = DragImage::rgba(thumb.width, thumb.height, &thumb.rgba)
            {
                drag = drag.image(img.size(48.0, 48.0));
            }
            Some(drag)
        }
    }
}

/// Joins selected snippets with newlines while the result stays within the Shelf text cap.
///
/// A drag carries exactly one text payload, so a multi-text drag joins the selected snippets
/// with `"\n"` in visual order (and stops before exceeding `SHELF_TEXT_MAX_BYTES`). This is
/// intentionally different from Cmd+C, which writes every selected snippet as its own
/// pasteboard item so a target can keep them separate.
fn join_selection_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut joined = String::new();
    for text in texts {
        if text.is_empty() {
            continue;
        }
        let separator = usize::from(!joined.is_empty());
        if joined.len() + separator + text.len() > SHELF_TEXT_MAX_BYTES {
            break;
        }
        if separator == 1 {
            joined.push('\n');
        }
        joined.push_str(text);
    }
    (!joined.is_empty()).then_some(joined)
}

/// Payload for a drag that started on the tile `id`: the whole selection when that tile is part
/// of a multi-selection, otherwise just that tile. A press on an unselected tile replaces the
/// selection before the drag threshold is crossed, so this stays a single-tile drag.
pub fn shelf_drag_item_for_tile(state: &NotchShellState, id: &str) -> Option<DragItem> {
    let shelf = state.machine().shelf();
    let entry = shelf.get(id)?;
    if entry.is_offline() {
        return None;
    }
    let thumbnail = shelf.thumbnail(id);
    if shelf.selection_count() > 1 && shelf.is_selected(id) {
        shelf_selection_drag_item(shelf.selected_entries(), thumbnail)
    } else {
        shelf_drag_item(entry, thumbnail)
    }
}

/// Which visible tile contains a tray-local press point, if any.
///
/// The tray is laid out from [`ShelfTrayMetrics::STANDARD`]: horizontal padding, the
/// count/paging header, a section gap, then a full-height grid of tiles with the shared gaps.
/// The hit test calls the same metric function as the renderer, so a mouse-down always selects
/// the tile the pointer is actually over even though the tray observes presses window-wide.
fn shelf_tile_at_tray_point(state: &NotchShellState, x: f32, y: f32) -> Option<String> {
    let column =
        ShelfTrayMetrics::STANDARD.tile_index_at(x, y, DropLayout::standard().shelf.height)?;
    state
        .machine()
        .shelf()
        .visible_items()
        .get(column)
        .map(|entry| entry.id().to_owned())
}

/// One quiet glyph tint per category; text stays monochrome.
fn category_tint(category: ShelfFileCategory) -> Color {
    match category {
        ShelfFileCategory::Image | ShelfFileCategory::Code => theme::notch::status_sage(),
        ShelfFileCategory::Document | ShelfFileCategory::Archive => theme::notch::status_sand(),
        ShelfFileCategory::Audio => theme::notch::status_clay(),
        ShelfFileCategory::Folder | ShelfFileCategory::Video => theme::notch::accent(),
        ShelfFileCategory::Text | ShelfFileCategory::Other => theme::notch::ink_secondary(),
    }
}

fn category_icon(category: ShelfFileCategory) -> &'static Icon {
    match category {
        ShelfFileCategory::Folder => &icons::FILE_FOLDER_ICON,
        ShelfFileCategory::Image => &icons::FILE_IMAGE_ICON,
        ShelfFileCategory::Document => &icons::FILE_DOC_ICON,
        ShelfFileCategory::Audio => &icons::FILE_AUDIO_ICON,
        ShelfFileCategory::Video => &icons::FILE_VIDEO_ICON,
        ShelfFileCategory::Archive => &icons::FILE_ARCHIVE_ICON,
        ShelfFileCategory::Code => &icons::FILE_CODE_ICON,
        ShelfFileCategory::Text => &icons::TEXT_QUOTE_ICON,
        ShelfFileCategory::Other => &icons::FILE_GENERIC_ICON,
    }
}

/// Renders the expanded Shelf tab: full-height AirDrop column left, tile tray right.
pub fn view(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let share = state.machine().share();
    let drop_revision = state.machine().drop().revision();
    let motion = state.motion_spec();

    let airdrop_slot = memo(
        KEY_AIRDROP_SLOT,
        (
            share.revision(),
            shelf.online_file_count(),
            drop_revision,
            motion.speed(),
        ),
        || build_airdrop_slot(state),
    );
    let tray_slot = memo(
        KEY_SHELF_SLOT,
        (shelf.revision(), drop_revision, motion.speed()),
        || build_file_tray(state),
    );

    row()
        .key(KEY_NOTCH_CONTENT)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(DropLayout::ZONE_GAP)
        .transition(Transition::none())
        .child(airdrop_slot)
        .child(tray_slot)
}

fn build_airdrop_slot(state: &NotchShellState) -> El {
    let motion = state.motion_spec();
    let share = state.machine().share();
    // Text snippets have no file representation to AirDrop/share; offline files cannot be read.
    let staged_count = state.machine().shelf().online_file_count();
    let drop_hovered = state.machine().drop().is_airdrop_highlighted();
    let active = share.active();
    let last_outcome = share.last_outcome();
    let rejection = state
        .machine()
        .drop()
        .rejection()
        .filter(|rejection| rejection.zone() == DropZone::AirDrop);
    let accent = theme::notch::accent();

    let (fill_color, border_width, border_color, dashed) = if drop_hovered {
        (
            theme::notch::accent_wash(0.06),
            1.35,
            accent.alpha(theme::notch::AIRDROP_HOVER_BORDER_ALPHA),
            true,
        )
    } else if active.is_some() {
        (
            theme::notch::accent_wash(0.04),
            1.25,
            accent.alpha(theme::notch::AIRDROP_ACTIVE_BORDER_ALPHA),
            false,
        )
    } else {
        (
            Color::TRANSPARENT,
            1.0,
            accent.alpha(theme::notch::AIRDROP_IDLE_BORDER_ALPHA),
            true,
        )
    };

    let (badge_fill, badge_border, glyph_color) = if drop_hovered || active.is_some() {
        (
            theme::notch::accent_wash(0.18),
            accent.alpha(0.62),
            theme::notch::ink_primary(),
        )
    } else {
        (theme::notch::accent_wash(0.10), accent.alpha(0.62), accent)
    };

    let headline = match active {
        Some(sess) if sess.target == ShareTarget::SystemShare => "Share",
        _ => "AirDrop",
    };

    let status_el = if drop_hovered {
        el().key(KEY_AIRDROP_DROP_BADGE)
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .fill(theme::notch::accent_wash(0.18))
            .border(1.0, accent.alpha(0.40))
            .transition(Transition::none())
            .child(
                text("Release to AirDrop")
                    .font(theme::body(8.5, 600.0))
                    .color(theme::notch::ink_primary())
                    .single_line(),
            )
    } else if let Some(sess) = active {
        let label = match sess.target {
            ShareTarget::AirDrop => "Sharing via AirDrop…",
            ShareTarget::SystemShare => "Share sheet open",
        };
        el().key(KEY_AIRDROP_STATUS_BADGE)
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .fill(theme::notch::accent_wash(0.14))
            .border(1.0, accent.alpha(0.38))
            .transition(Transition::none())
            .child(
                text(label)
                    .font(theme::body(8.5, 600.0))
                    .color(theme::notch::ink_primary())
                    .single_line(),
            )
    } else if let Some(rejection) = rejection {
        let sand = theme::notch::status_sand();
        el().key(KEY_AIRDROP_DROP_ERROR)
            .max_w(134.0)
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .fill(sand.alpha(0.12))
            .border(1.0, sand.alpha(0.34))
            .transition(Transition::none())
            .child(
                text(rejection.message())
                    .font(theme::body(8.5, 600.0))
                    .color(sand)
                    .truncate(),
            )
    } else if let Some(outcome) = last_outcome {
        match outcome {
            ShareOutcome::Completed { target, .. } => {
                let sage = theme::notch::status_sage();
                let label = match target {
                    ShareTarget::AirDrop => "Sent via AirDrop",
                    ShareTarget::SystemShare => "Shared",
                };
                el().key(KEY_AIRDROP_STATUS_BADGE)
                    .px(6.0)
                    .py(2.0)
                    .radius(5.0)
                    .fill(sage.alpha(0.12))
                    .border(1.0, sage.alpha(0.32))
                    .transition(Transition::none())
                    .child(
                        text(label)
                            .font(theme::body(8.5, 600.0))
                            .color(sage)
                            .single_line(),
                    )
            }
            ShareOutcome::Failed { reason, .. } => {
                let sand = theme::notch::status_sand();
                el().key(KEY_AIRDROP_STATUS_BADGE)
                    .max_w(134.0)
                    .px(6.0)
                    .py(2.0)
                    .radius(5.0)
                    .fill(sand.alpha(0.12))
                    .border(1.0, sand.alpha(0.34))
                    .transition(Transition::none())
                    .child(
                        text(reason)
                            .font(theme::body(8.5, 600.0))
                            .color(sand)
                            .truncate(),
                    )
            }
        }
    } else if staged_count > 0 {
        let label = if staged_count == 1 {
            String::from("Send 1 staged")
        } else {
            format!("Send {staged_count} staged")
        };
        el().key(KEY_AIRDROP_SEND_STAGED)
            .px(8.0)
            .py(2.5)
            .radius(5.0)
            .fill(theme::notch::accent())
            .transition(Transition::none())
            .child(
                text(label)
                    .font(theme::body(8.5, 650.0))
                    .color(theme::notch::on_accent())
                    .single_line(),
            )
    } else {
        text("Drop to share nearby")
            .font(theme::body(9.0, 450.0))
            .color(theme::notch::ink_tertiary())
            .align(Align::Center)
            .truncate()
    };

    let mut slot = col()
        .key(KEY_AIRDROP_SLOT)
        .label("AirDrop")
        .w(DropLayout::AIRDROP_WIDTH)
        .h_full()
        .px(10.0)
        .py(10.0)
        .fill(fill_color)
        .border(border_width, border_color)
        .motion(crate::to_rune_spring(motion.drop_zone))
        .transition(Transition::none())
        .center()
        .gap(5.5)
        .on_drop_hover(|s: &mut NotchShellState, hovering, tx| {
            s.dispatch(
                PlatformEvent::DropSessionChanged {
                    active: hovering,
                    zone: hovering.then_some(DropZone::AirDrop),
                },
                tx,
            );
        })
        .on_drop_files(|s: &mut NotchShellState, paths, tx| {
            s.dispatch(
                PlatformEvent::DropFilesDropped {
                    zone: DropZone::AirDrop,
                    paths: paths.to_vec(),
                },
                tx,
            );
        })
        .child(
            el().size(32.0, 32.0)
                .radius(8.0)
                .continuous_corners()
                .fill(badge_fill)
                .border(1.0, badge_border)
                .center()
                .child(icons::icon(&icons::AIRDROP_ICON, 17.0, glyph_color)),
        )
        .child(
            text(headline)
                .font(theme::heading(12.0, 650.0))
                .color(theme::notch::ink_primary())
                .single_line(),
        )
        .child(status_el);

    if dashed {
        let (dash, gap) = if drop_hovered { (5.0, 3.0) } else { (4.0, 3.0) };
        slot = slot.border_dash(dash, gap);
    }

    if staged_count > 0 && active.is_none() {
        slot = slot
            .hover(theme::notch::ink_primary().alpha(0.04))
            .press_scale(0.98)
            .cursor(Cursor::Pointer)
            .on_press_tx(|s: &mut NotchShellState, tx| {
                s.dispatch(
                    PlatformEvent::ShareStagedShelfItems {
                        target: ShareTarget::AirDrop,
                        anchor: None,
                    },
                    tx,
                );
            });
    }

    slot
}

fn build_file_tray(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let highlighted = state.machine().drop().is_shelf_highlighted();
    let motion = state.motion_spec();
    let accent = theme::notch::accent();

    let rejection = state
        .machine()
        .drop()
        .rejection()
        .filter(|rejection| rejection.zone() == DropZone::Shelf);
    let header = tray_header(
        shelf.file_count(),
        shelf.text_count(),
        shelf.selection_count(),
        shelf.page(),
        shelf.page_count(),
        highlighted,
        rejection,
    );
    let body = if shelf.is_empty() {
        empty_tray_body(highlighted)
    } else {
        populated_tray_grid(state, shelf.visible_items())
    };

    let metrics = ShelfTrayMetrics::STANDARD;
    let mut tray = col()
        .key(KEY_SHELF_SLOT)
        .w(DropLayout::SHELF_WIDTH)
        .h_full()
        .px(metrics.pad_x)
        .py(metrics.pad_y)
        .gap(metrics.section_gap)
        .fill(if highlighted {
            theme::notch::accent_wash(0.04)
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if highlighted {
                accent.alpha(0.55)
            } else {
                theme::notch::hairline()
            },
        )
        .motion(crate::to_rune_spring(motion.drop_zone))
        .transition(Transition::none())
        .on_any_press(|s: &mut NotchShellState, button, press, tx| {
            // A plain mouse-down selects the tile under the pointer before Rune can start a
            // drag-out, so a drag from an unselected tile carries only that tile while a drag
            // from a selected one keeps the whole selection. Cmd/Shift clicks are resolved on
            // release by the tile's own `on_press`, which Rune runs only when the press never
            // became a drag.
            if button != PointerButton::Primary {
                return;
            }
            let mods = tx.mods();
            if mods.cmd || mods.shift || mods.alt || mods.ctrl || mods.logo {
                return;
            }
            if let Some(id) = shelf_tile_at_tray_point(s, press.x, press.y) {
                s.dispatch(PlatformEvent::PressShelfItem { id }, tx);
            }
        })
        .on_drop_hover(|s: &mut NotchShellState, hovering, tx| {
            s.dispatch(
                PlatformEvent::DropSessionChanged {
                    active: hovering,
                    zone: hovering.then_some(DropZone::Shelf),
                },
                tx,
            );
        })
        .on_drop_files(|s: &mut NotchShellState, paths, tx| {
            s.dispatch(
                PlatformEvent::DropFilesDropped {
                    zone: DropZone::Shelf,
                    paths: paths.to_vec(),
                },
                tx,
            );
        })
        .child(header)
        .child(body);

    if highlighted {
        tray = tray.border_dash(4.0, 3.0);
    }

    tray
}

fn tray_header(
    files: usize,
    texts: usize,
    selected: usize,
    page: usize,
    page_count: usize,
    highlighted: bool,
    rejection: Option<&glance_core::drop::DropRejection>,
) -> El {
    let accent = theme::notch::accent();
    let count_label = match (files, texts) {
        (0, 0) => String::from("Empty"),
        (1, 0) => String::from("1 file"),
        (n, 0) => format!("{n} files"),
        (0, 1) => String::from("1 text"),
        (0, n) => format!("{n} texts"),
        (files, texts) => format!("{} items", files + texts),
    };

    let mut header = row()
        .key(KEY_SHELF_HEADER)
        .w_full()
        .h(ShelfTrayMetrics::STANDARD.header_height)
        .items_center()
        .gap(6.0)
        .child(
            text("SHELF")
                .font(theme::body(8.0, 600.0).tracking(0.7))
                .color(if highlighted {
                    accent
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line(),
        )
        .child(
            text(count_label)
                .key("shelf-count")
                .font(theme::number(9.0, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line()
                .transition(Transition::none()),
        );

    if selected > 1 {
        header = header.child(
            text(format!("{selected} selected"))
                .key(KEY_SHELF_SELECTION_COUNT)
                .font(theme::number(9.0, 550.0))
                .color(accent)
                .single_line()
                .transition(Transition::none()),
        );
    }

    if highlighted {
        header = header.child(
            el().key(KEY_SHELF_DROP_BADGE)
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .fill(theme::notch::accent_wash(0.12))
                .transition(Transition::none())
                .child(
                    text("Release to stage")
                        .font(theme::body(8.0, 600.0))
                        .color(accent)
                        .single_line(),
                ),
        );
    }

    if let Some(rejection) = rejection {
        let sand = theme::notch::status_sand();
        header = header.child(
            el().key(KEY_SHELF_DROP_ERROR)
                .max_w(180.0)
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .fill(sand.alpha(0.10))
                .transition(Transition::none())
                .child(
                    text(rejection.message())
                        .font(theme::body(8.0, 500.0))
                        .color(sand)
                        .truncate(),
                ),
        );
    }

    header = header.child(spacer().key("shelf-header-spacer"));

    if page_count > 1 {
        let can_prev = page > 0;
        let can_next = page + 1 < page_count;
        let prev_page = page.saturating_sub(1);
        let next_page = (page + 1).min(page_count.saturating_sub(1));

        let mut prev_btn = el()
            .key(KEY_SHELF_PAGE_PREV)
            .size(14.0, 14.0)
            .radius(3.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_LEFT_ICON,
                9.0,
                if can_prev {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary().alpha(theme::notch::DISABLED_INK_ALPHA)
                },
            ));
        if can_prev {
            prev_btn = prev_btn
                .hover(theme::notch::ink_primary().alpha(0.06))
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: prev_page }, tx);
                });
        }

        let mut next_btn = el()
            .key(KEY_SHELF_PAGE_NEXT)
            .size(14.0, 14.0)
            .radius(3.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_RIGHT_ICON,
                9.0,
                if can_next {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary().alpha(theme::notch::DISABLED_INK_ALPHA)
                },
            ));
        if can_next {
            next_btn = next_btn
                .hover(theme::notch::ink_primary().alpha(0.06))
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: next_page }, tx);
                });
        }

        header = header
            .child(
                text(format!("{}/{}", page + 1, page_count))
                    .font(theme::number(8.5, 500.0))
                    .color(theme::notch::ink_tertiary())
                    .single_line(),
            )
            .child(prev_btn)
            .child(next_btn);
    }

    if files > 0 {
        header = header.child(
            el().key(KEY_SHELF_SHARE_ALL)
                .size(16.0, 14.0)
                .radius(3.0)
                .hover(theme::notch::ink_primary().alpha(0.06))
                .press_scale(0.93)
                .cursor(Cursor::Pointer)
                .center()
                .transition(Transition::none())
                .on_press_tx(|s: &mut NotchShellState, tx| {
                    s.dispatch(
                        PlatformEvent::ShareStagedShelfItems {
                            target: ShareTarget::SystemShare,
                            anchor: None,
                        },
                        tx,
                    );
                })
                .child(icons::icon(
                    &icons::SHARE_ICON,
                    10.0,
                    theme::notch::ink_secondary(),
                )),
        );
    }

    header
}

fn empty_tray_body(highlighted: bool) -> El {
    let accent = theme::notch::accent();
    let icon_color = if highlighted {
        accent
    } else {
        theme::notch::ink_secondary()
    };
    let headline = if highlighted {
        "Drop files here to stage"
    } else {
        "Drop files to keep handy"
    };
    let subline = if highlighted {
        "Deduplicated & saved with secure bookmarks"
    } else {
        "Drag out to any app · Right-click to share or reveal"
    };

    col()
        .key(KEY_SHELF_EMPTY)
        .w_full()
        .grow(1.0)
        .center()
        .gap(3.0)
        .transition(Transition::none())
        .child(
            el().size(26.0, 26.0)
                .radius(7.0)
                .continuous_corners()
                .fill(if highlighted {
                    theme::notch::accent_wash(0.16)
                } else {
                    Color::TRANSPARENT
                })
                .center()
                .child(icons::icon(&icons::SHELF_DROP_ICON, 18.0, icon_color)),
        )
        .child(
            text(headline)
                .font(theme::body(10.5, 600.0))
                .color(if highlighted {
                    theme::notch::ink_primary()
                } else {
                    theme::notch::ink_primary().alpha(0.86)
                })
                .single_line(),
        )
        .child(
            text(subline)
                .font(theme::body(8.5, 400.0))
                .color(if highlighted {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary()
                })
                .truncate(),
        )
}

fn populated_tray_grid(state: &NotchShellState, items: &[ShelfEntry]) -> El {
    let mut grid = row()
        .key(KEY_SHELF_GRID)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .gap(ShelfTrayMetrics::STANDARD.tile_gap)
        .transition(Transition::none());

    for item in items {
        grid = grid.child(shelf_item_tile(state, item));
    }
    grid
}

fn shelf_item_tile(state: &NotchShellState, entry: &ShelfEntry) -> El {
    let motion = state.motion_spec();
    let id = entry.id();
    let category = entry.category();
    let selected = state.machine().shelf().is_selected(id);
    let highlighted = state.machine().shelf().is_highlighted(id);
    let border_color = if highlighted {
        theme::notch::accent().alpha(HIGHLIGHTED_TILE_ACCENT_ALPHA)
    } else if selected {
        theme::notch::accent().alpha(SELECTED_TILE_ACCENT_ALPHA)
    } else {
        theme::notch::hairline()
    };
    let fill = if highlighted {
        theme::notch::accent_wash(0.12)
    } else if selected {
        theme::notch::accent_wash(0.06)
    } else {
        Color::TRANSPARENT
    };

    let preview = match entry {
        ShelfEntry::File(_) => {
            if let Some(pixels) = state.shelf_pixels(id) {
                el().key(shelf_thumb_key(id))
                    .size(TILE_PREVIEW, TILE_PREVIEW)
                    .radius(6.0)
                    .continuous_corners()
                    .pixels_fit(pixels, SurfaceFit::Fit)
                    .border(1.0, theme::notch::hairline())
            } else {
                el().key(shelf_item_icon_key(id))
                    .size(TILE_PREVIEW, TILE_PREVIEW)
                    .radius(6.0)
                    .continuous_corners()
                    .fill(category_tint(category).alpha(0.10))
                    .border(1.0, theme::notch::hairline())
                    .center()
                    .child(icons::icon(
                        category_icon(category),
                        TILE_PREVIEW * 0.5,
                        category_tint(category),
                    ))
            }
        }
        ShelfEntry::Text(_) => el()
            .key(shelf_item_icon_key(id))
            .size(TILE_PREVIEW, TILE_PREVIEW)
            .radius(6.0)
            .continuous_corners()
            .fill(theme::notch::ink_primary().alpha(0.04))
            .border(1.0, theme::notch::hairline())
            .center()
            .child(icons::icon(
                &icons::TEXT_QUOTE_ICON,
                TILE_PREVIEW * 0.5,
                category_tint(category),
            )),
    };

    let drag_id = id.to_owned();
    let menu_id = id.to_owned();
    let select_id = id.to_owned();
    let is_text = entry.is_text();
    let is_offline = entry.is_offline();

    let mut tile = col()
        .key(shelf_item_key(id))
        .w(ShelfTrayMetrics::STANDARD.tile_width)
        .h_full()
        .px(6.0)
        .py(5.0)
        .radius(8.0)
        .continuous_corners()
        .fill(fill)
        .hover(theme::notch::ink_primary().alpha(0.04))
        .border(1.0, border_color)
        .press_scale(0.96)
        .motion(crate::to_rune_spring(motion.shelf_card))
        .items_center()
        .justify_center()
        .gap(3.0)
        .cursor(if is_offline {
            Cursor::NotAllowed
        } else {
            Cursor::Grab
        })
        .transition(Transition::none())
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            let mods = tx.mods();
            let event = if mods.shift {
                PlatformEvent::ExtendShelfSelection {
                    id: select_id.clone(),
                }
            } else if mods.cmd {
                PlatformEvent::ToggleShelfSelection {
                    id: select_id.clone(),
                }
            } else {
                PlatformEvent::SelectShelfItem {
                    id: select_id.clone(),
                }
            };
            s.dispatch(event, tx);
        })
        // No `press_on_down`: Rune runs this `on_press` on release, and only when the press
        // never crossed the drag-out threshold, which is exactly the Finder click-to-collapse
        // case. The tray's window-wide press observer selects an unselected tile on mouse-down
        // so a drag still carries the right payload.
        .on_secondary_press(move |s: &mut NotchShellState, press, tx| {
            s.dispatch(
                PlatformEvent::SelectShelfItem {
                    id: menu_id.clone(),
                },
                tx,
            );
            s.dispatch(PlatformEvent::SetCloseFence { fenced: true }, tx);
            let menu = if is_text {
                PopupMenu::new().item(PopupItem::new("remove", "Remove").symbol("trash"))
            } else if is_offline {
                // One clear affordance: outbound actions are absent, Remove always works.
                PopupMenu::new()
                    .item(
                        PopupItem::new("offline", "Offline — reconnect the volume")
                            .symbol("externaldrive.badge.xmark")
                            .enabled(false),
                    )
                    .separator()
                    .item(PopupItem::new("remove", "Remove").symbol("trash"))
            } else {
                PopupMenu::new()
                    .item(PopupItem::new("airdrop", "AirDrop").symbol("airdrop"))
                    .item(PopupItem::new("share", "Share…").symbol("square.and.arrow.up"))
                    .separator()
                    .item(PopupItem::new("reveal", "Reveal in Finder").symbol("folder"))
                    .separator()
                    .item(PopupItem::new("remove", "Remove").symbol("trash"))
            };
            let picked_id = menu_id.clone();
            let anchor = Some(ShareAnchor {
                x: press.x,
                y: press.y,
            });
            tx.popup_menu(menu, press, move |s: &mut NotchShellState, picked, tx| {
                // Dispatch share BEFORE releasing popup fence so auto-close fencing transfers
                // seamlessly into the active sharing session without any un-fenced gap.
                match picked {
                    Some("airdrop") => {
                        s.dispatch(
                            PlatformEvent::ShareShelfItem {
                                id: picked_id,
                                target: ShareTarget::AirDrop,
                                anchor,
                            },
                            tx,
                        );
                    }
                    Some("share") => {
                        s.dispatch(
                            PlatformEvent::ShareShelfItem {
                                id: picked_id,
                                target: ShareTarget::SystemShare,
                                anchor,
                            },
                            tx,
                        );
                    }
                    Some("reveal") => {
                        s.dispatch(PlatformEvent::RevealShelfItem { id: picked_id }, tx);
                    }
                    Some("remove") => {
                        s.dispatch(PlatformEvent::RemoveShelfItem { id: picked_id }, tx);
                    }
                    _ => {}
                }
                s.dispatch(PlatformEvent::SetCloseFence { fenced: false }, tx);
            });
        });

    // Only a reachable file can start a native drag: the tile keeps its normal press selection
    // and the NotAllowed cursor while offline.
    if !is_offline {
        tile = tile
            .drag_out(move |s: &NotchShellState| shelf_drag_item_for_tile(s, &drag_id))
            .on_drag_start(|s: &mut NotchShellState, tx| {
                s.dispatch(PlatformEvent::SetCloseFence { fenced: true }, tx);
            })
            .on_drag_end(|s: &mut NotchShellState, _outcome, tx| {
                s.dispatch(PlatformEvent::SetCloseFence { fenced: false }, tx);
            });
    }

    tile = tile.child(preview);
    if is_offline {
        tile = tile.child(
            el().key(shelf_item_offline_key(id))
                .absolute(3.0, 3.0)
                .px(4.0)
                .py(1.0)
                .radius(4.0)
                .fill(theme::notch::status_sand().alpha(0.16))
                .border(1.0, theme::notch::status_sand().alpha(0.40))
                .transition(Transition::none())
                .child(
                    text("Offline")
                        .font(theme::body(8.0, 650.0))
                        .color(theme::notch::status_sand())
                        .single_line(),
                ),
        );
    }
    tile.child(
        text(entry.display_name())
            .key(shelf_item_name_key(id))
            .font(theme::body(10.0, 550.0))
            .color(theme::notch::ink_primary())
            .w_full()
            .align(Align::Center)
            .truncate(),
    )
    .child(
        text(entry.subtitle_label())
            .key(shelf_item_detail_key(id))
            .font(theme::number(8.5, 500.0))
            .color(if highlighted {
                theme::notch::ink_secondary()
            } else {
                theme::notch::ink_tertiary()
            })
            .align(Align::Center)
            .single_line(),
    )
}
