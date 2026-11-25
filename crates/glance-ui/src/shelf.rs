//! Expanded File Shelf tab view: left lazy AirDrop drop zone & quick trigger paired
//! with an interactive, memoized File Tray supporting drag-in, native drag-out,
//! bounded 96×96 QuickLook thumbnails, static vector fallbacks, quick System Share,
//! and native right-click context menus (AirDrop, Share…, Reveal in Finder, Remove)
//! with seamless auto-close fencing.
//!
//! Strictly avoids rounded/corner clips, blur passes and opacity transitions
//! so Rune never allocates per-frame `Rgba16Float` offscreen layers during spring motion.

use glance_core::drop::{DropLayout, DropZone};
use glance_core::platform::PlatformEvent;
use glance_core::share::{ShareAnchor, ShareOutcome, ShareTarget};
use glance_core::shelf::{ShelfFileCategory, ShelfItem};
use rune::{
    Align, Color, Cursor, DragImage, DragItem, El, Icon, PopupItem, PopupMenu, SurfaceFit,
    Transition, col, el, memo, row, spacer, text,
};

use crate::notch_shell::{KEY_NOTCH_CONTENT, NotchShellState};
use crate::{icons, theme};

/// Left-column interactive AirDrop drop-target & quick-send key.
pub const KEY_AIRDROP_SLOT: &str = "slot-airdrop";
pub const KEY_AIRDROP_DROP_BADGE: &str = "airdrop-drop-badge";
pub const KEY_AIRDROP_DROP_ERROR: &str = "airdrop-drop-error";
pub const KEY_AIRDROP_STATUS_BADGE: &str = "airdrop-status-badge";
pub const KEY_AIRDROP_SEND_STAGED: &str = "airdrop-send-staged";
/// Right-column interactive File Tray drop-target key.
pub const KEY_SHELF_SLOT: &str = "slot-shelf";
pub const KEY_SHELF_HEADER: &str = "shelf-header";
pub const KEY_SHELF_EMPTY: &str = "shelf-empty";
pub const KEY_SHELF_GRID: &str = "shelf-grid";
pub const KEY_SHELF_DROP_BADGE: &str = "shelf-drop-badge";
pub const KEY_SHELF_DROP_ERROR: &str = "shelf-drop-error";
pub const KEY_SHELF_SHARE_ALL: &str = "shelf-share-all";
pub const KEY_SHELF_PAGE_PREV: &str = "shelf-page-prev";
pub const KEY_SHELF_PAGE_NEXT: &str = "shelf-page-next";

pub fn shelf_item_key(id: &str) -> String {
    format!("shelf-item-{id}")
}

pub fn shelf_thumb_key(id: &str) -> String {
    format!("shelf-thumb-{id}")
}

/// One accent + semantic status tints only; the glyph carries the file-type identity.
fn category_visual(category: ShelfFileCategory) -> (&'static Icon, Color) {
    match category {
        ShelfFileCategory::Folder => (&icons::FILE_FOLDER_ICON, theme::notch::accent()),
        ShelfFileCategory::Image => (&icons::FILE_IMAGE_ICON, theme::notch::status_sage()),
        ShelfFileCategory::Document => (&icons::FILE_DOC_ICON, theme::notch::status_sand()),
        ShelfFileCategory::Audio => (&icons::FILE_AUDIO_ICON, theme::notch::status_clay()),
        ShelfFileCategory::Video => (&icons::FILE_VIDEO_ICON, theme::notch::accent()),
        ShelfFileCategory::Archive => (&icons::FILE_ARCHIVE_ICON, theme::notch::status_sand()),
        ShelfFileCategory::Code => (&icons::FILE_CODE_ICON, theme::notch::status_sage()),
        ShelfFileCategory::Other => (&icons::FILE_GENERIC_ICON, theme::notch::ink_secondary()),
    }
}

/// Renders the two-column expanded Shelf tab (`AirDrop` drop zone on left, interactive `File Tray` on right).
pub fn view(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let share = state.machine().share();

    let drop_revision = state.machine().drop().revision();
    let motion = state.motion_spec();
    let airdrop_slot = memo(
        KEY_AIRDROP_SLOT,
        (
            share.revision(),
            shelf.items().len(),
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
        .gap(DropLayout::ZONE_GAP)
        .transition(Transition::none())
        .child(airdrop_slot)
        .child(tray_slot)
}

fn build_airdrop_slot(state: &NotchShellState) -> El {
    let motion = state.motion_spec();
    let share = state.machine().share();
    let staged_count = state.machine().shelf().items().len();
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
            theme::notch::accent_wash(0.12),
            1.35,
            accent.alpha(0.62),
            true,
        )
    } else if active.is_some() {
        (
            theme::notch::accent_wash(0.09),
            1.25,
            accent.alpha(0.46),
            false,
        )
    } else {
        (
            theme::notch::canvas_bg(),
            1.0,
            theme::notch::hairline(),
            true,
        )
    };

    let (badge_fill, badge_border, glyph_color) = if drop_hovered || active.is_some() {
        (
            theme::notch::accent_wash(0.20),
            accent.alpha(0.40),
            theme::notch::ink_primary(),
        )
    } else {
        (theme::notch::accent_wash(0.12), accent.alpha(0.24), accent)
    };

    let headline = match active {
        Some(sess) if sess.target == ShareTarget::SystemShare => "Share",
        _ => "AirDrop",
    };

    let status_el = if drop_hovered {
        el().key(KEY_AIRDROP_DROP_BADGE)
            .px(7.5)
            .py(2.0)
            .radius(5.5)
            .fill(theme::notch::accent_wash(0.22))
            .border(1.0, accent.alpha(0.40))
            .transition(Transition::none())
            .child(
                text("Release to AirDrop")
                    .font(theme::body(9.0, 600.0))
                    .color(theme::notch::ink_primary())
                    .single_line(),
            )
    } else if let Some(sess) = active {
        let label = match sess.target {
            ShareTarget::AirDrop => "Sharing via AirDrop…",
            ShareTarget::SystemShare => "Share sheet open",
        };
        el().key(KEY_AIRDROP_STATUS_BADGE)
            .px(7.5)
            .py(2.0)
            .radius(5.5)
            .fill(theme::notch::accent_wash(0.20))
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
            .px(7.5)
            .py(2.0)
            .radius(5.5)
            .fill(sand.alpha(0.16))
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
                    .px(7.5)
                    .py(2.0)
                    .radius(5.5)
                    .fill(sage.alpha(0.16))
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
                    .px(7.5)
                    .py(2.0)
                    .radius(5.5)
                    .fill(sand.alpha(0.16))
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
            .px(9.0)
            .py(2.5)
            .radius(6.0)
            .fill(theme::notch::accent())
            .transition(Transition::none())
            .child(
                text(label)
                    .font(theme::body(9.0, 650.0))
                    .color(theme::notch::on_accent())
                    .single_line(),
            )
    } else {
        text("Drop to share nearby")
            .font(theme::body(9.5, 450.0))
            .color(theme::notch::ink_tertiary())
            .align(Align::Center)
            .truncate()
    };

    let mut slot = col()
        .w(DropLayout::AIRDROP_WIDTH)
        .h_full()
        .px(10.0)
        .py(10.0)
        .radius(14.0)
        .continuous_corners()
        .fill(fill_color)
        .border(border_width, border_color)
        .motion(motion.drop_zone)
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
                .radius(9.0)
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
            .hover(theme::notch::ink_primary().alpha(0.06))
            .press_scale(0.96)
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
    let motion = state.motion_spec();
    let shelf = state.machine().shelf();
    let highlighted = state.machine().drop().is_shelf_highlighted();
    let accent = theme::notch::accent();

    let fill_color = if highlighted {
        theme::notch::accent_wash(0.10)
    } else {
        theme::notch::canvas_bg()
    };
    let border_color = if highlighted {
        accent.alpha(0.62)
    } else {
        theme::notch::hairline()
    };
    let border_width = if highlighted { 1.35 } else { 1.0 };

    let rejection = state
        .machine()
        .drop()
        .rejection()
        .filter(|rejection| rejection.zone() == DropZone::Shelf);
    let header = tray_header(
        shelf.items().len(),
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

    let mut tray = col()
        .grow(1.0)
        .shrink()
        .h_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .radius(14.0)
        .continuous_corners()
        .fill(fill_color)
        .motion(motion.drop_zone)
        .transition(Transition::none())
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
        tray = tray
            .border(border_width, border_color)
            .border_dash(5.0, 3.0);
    } else {
        tray = tray.border(1.0, border_color);
    }

    tray
}

fn tray_header(
    total_items: usize,
    page: usize,
    page_count: usize,
    highlighted: bool,
    rejection: Option<&glance_core::drop::DropRejection>,
) -> El {
    let accent = theme::notch::accent();

    let mut header = row()
        .key(KEY_SHELF_HEADER)
        .w_full()
        .h(14.0)
        .items_center()
        .gap(6.0)
        .child(
            text("FILE SHELF")
                .font(theme::body(9.5, 700.0).tracking(0.7))
                .color(if highlighted {
                    accent
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line(),
        );

    if highlighted {
        header = header.child(
            el().key(KEY_SHELF_DROP_BADGE)
                .px(6.0)
                .py(1.0)
                .radius(4.0)
                .fill(theme::notch::accent_wash(0.20))
                .border(1.0, accent.alpha(0.36))
                .transition(Transition::none())
                .child(
                    text("Release to stage")
                        .font(theme::body(9.0, 600.0))
                        .color(theme::notch::ink_primary())
                        .single_line(),
                ),
        );
    }

    if let Some(rejection) = rejection {
        let sand = theme::notch::status_sand();
        header = header.child(
            el().key(KEY_SHELF_DROP_ERROR)
                .max_w(230.0)
                .px(6.0)
                .py(1.0)
                .radius(4.0)
                .fill(sand.alpha(0.16))
                .border(1.0, sand.alpha(0.34))
                .transition(Transition::none())
                .child(
                    text(rejection.message())
                        .font(theme::body(8.5, 600.0))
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
            .size(16.0, 14.0)
            .radius(6.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_LEFT_ICON,
                9.0,
                if can_prev {
                    theme::notch::ink_primary().alpha(0.80)
                } else {
                    theme::notch::ink_tertiary().alpha(0.40)
                },
            ));
        if can_prev {
            prev_btn = prev_btn
                .fill(theme::notch::surface_well())
                .hover(theme::notch::surface_raised())
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: prev_page }, tx);
                });
        }

        let mut next_btn = el()
            .key(KEY_SHELF_PAGE_NEXT)
            .size(16.0, 14.0)
            .radius(6.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_RIGHT_ICON,
                9.0,
                if can_next {
                    theme::notch::ink_primary().alpha(0.80)
                } else {
                    theme::notch::ink_tertiary().alpha(0.40)
                },
            ));
        if can_next {
            next_btn = next_btn
                .fill(theme::notch::surface_well())
                .hover(theme::notch::surface_raised())
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: next_page }, tx);
                });
        }

        header = header
            .child(
                text(format!("{}/{}", page + 1, page_count))
                    .font(theme::number(9.0, 500.0))
                    .color(theme::notch::ink_tertiary())
                    .single_line(),
            )
            .child(prev_btn)
            .child(next_btn);
    }

    if total_items > 0 {
        header = header.child(
            el().key(KEY_SHELF_SHARE_ALL)
                .size(18.0, 14.0)
                .radius(6.0)
                .fill(theme::notch::surface_well())
                .hover(theme::notch::surface_raised())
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

    let count_label = match total_items {
        0 => String::from("Empty"),
        1 => String::from("1 file"),
        n => format!("{n} files"),
    };

    header.child(
        text(count_label)
            .key("shelf-count")
            .font(theme::number(9.5, 500.0))
            .color(theme::notch::ink_tertiary())
            .single_line()
            .transition(Transition::none()),
    )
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
        .gap(4.0)
        .transition(Transition::none())
        .child(
            el().size(28.0, 28.0)
                .radius(8.0)
                .continuous_corners()
                .fill(if highlighted {
                    theme::notch::accent_wash(0.18)
                } else {
                    theme::notch::surface_well()
                })
                .center()
                .child(icons::icon(&icons::SHELF_DROP_ICON, 16.0, icon_color)),
        )
        .child(
            text(headline)
                .font(theme::heading(11.5, 650.0))
                .color(if highlighted {
                    theme::notch::ink_primary()
                } else {
                    theme::notch::ink_primary().alpha(0.84)
                })
                .single_line(),
        )
        .child(
            text(subline)
                .font(theme::body(9.5, 450.0))
                .color(if highlighted {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary()
                })
                .truncate(),
        )
}

fn populated_tray_grid(state: &NotchShellState, items: &[ShelfItem]) -> El {
    let mut grid = row()
        .key(KEY_SHELF_GRID)
        .w_full()
        .grow(1.0)
        .items_stretch()
        .gap(8.0)
        .transition(Transition::none());

    for item in items {
        grid = grid.child(shelf_item_card(state, item));
    }
    grid
}

fn shelf_item_card(state: &NotchShellState, item: &ShelfItem) -> El {
    let motion = state.motion_spec();
    let (cat_icon, cat_color) = category_visual(item.category);
    let preview = if let Some(pixels) = state.shelf_pixels(&item.id) {
        el().key(shelf_thumb_key(&item.id))
            .size(38.0, 38.0)
            .radius(8.0)
            .continuous_corners()
            .pixels_fit(pixels, SurfaceFit::Fit)
            .border(1.0, theme::notch::hairline())
    } else {
        el().size(38.0, 38.0)
            .radius(8.0)
            .continuous_corners()
            .fill(cat_color.alpha(0.12))
            .border(1.0, theme::notch::hairline())
            .center()
            .child(icons::icon(cat_icon, 19.0, cat_color))
    };

    let drag_id = item.id.clone();
    let menu_id = item.id.clone();

    col()
        .key(shelf_item_key(&item.id))
        .w(88.0)
        .h_full()
        .px(6.0)
        .py(5.0)
        .radius(12.0)
        .continuous_corners()
        .fill(theme::notch::surface_card())
        .hover(theme::notch::surface_raised())
        .border(1.0, theme::notch::hairline())
        .press_scale(0.96)
        .motion(motion.shelf_card)
        .items_center()
        .justify_center()
        .gap(3.0)
        .cursor(Cursor::Grab)
        .transition(Transition::none())
        .drag_out(move |s: &NotchShellState| {
            let item = s.machine().shelf().get(&drag_id)?;
            let mut drag = DragItem::new().file(&item.path);
            if let Some(thumb) = s.machine().shelf().thumbnail(&drag_id)
                && let Some(img) = DragImage::rgba(thumb.width, thumb.height, &thumb.rgba)
            {
                drag = drag.image(img.size(48.0, 48.0));
            }
            Some(drag)
        })
        .on_drag_start(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SetCloseFence { fenced: true }, tx);
        })
        .on_drag_end(|s: &mut NotchShellState, _outcome, tx| {
            s.dispatch(PlatformEvent::SetCloseFence { fenced: false }, tx);
        })
        .on_secondary_press(move |s: &mut NotchShellState, press, tx| {
            s.dispatch(PlatformEvent::SetCloseFence { fenced: true }, tx);
            let menu = PopupMenu::new()
                .item(PopupItem::new("airdrop", "AirDrop").symbol("airdrop"))
                .item(PopupItem::new("share", "Share…").symbol("square.and.arrow.up"))
                .separator()
                .item(PopupItem::new("reveal", "Reveal in Finder").symbol("folder"))
                .separator()
                .item(PopupItem::new("remove", "Remove").symbol("trash"));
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
        })
        .child(preview)
        .child(
            text(&item.display_name)
                .font(theme::body(10.0, 550.0))
                .color(theme::notch::ink_primary())
                .w_full()
                .align(Align::Center)
                .truncate(),
        )
        .child(
            text(item.subtitle_label())
                .font(theme::number(8.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line(),
        )
}
