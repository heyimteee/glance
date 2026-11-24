//! Expanded File Shelf tab view: left lazy AirDrop drop zone & quick trigger paired
//! with an interactive, memoized File Tray supporting drag-in, native drag-out,
//! bounded 96×96 QuickLook thumbnails, static vector fallbacks, quick System Share,
//! and native right-click context menus (AirDrop, Share…, Reveal in Finder, Remove)
//! with seamless auto-close fencing.
//!
//! Strictly avoids `.clip_rounded()`, `.clip_corners()`, `.blur()`, and `Transition::opacity()`
//! so Rune never allocates per-frame `Rgba16Float` offscreen layers during spring motion.

use glance_core::platform::PlatformEvent;
use glance_core::share::{ShareAnchor, ShareOutcome, ShareTarget};
use glance_core::shelf::{ShelfFileCategory, ShelfItem};
use rune::color::srgb_decode;
use rune::{
    Align, Color, Cursor, DragImage, DragItem, El, Icon, PopupItem, PopupMenu, SurfaceFit,
    TextStyle, Transition, col, el, icon, memo, row, spacer, text,
};

use crate::icons;
use crate::notch_shell::{KEY_NOTCH_CONTENT, NotchShellState};

/// Left-column interactive AirDrop drop-target & quick-send key.
pub const KEY_AIRDROP_SLOT: &str = "slot-airdrop";
pub const KEY_AIRDROP_DROP_BADGE: &str = "airdrop-drop-badge";
pub const KEY_AIRDROP_STATUS_BADGE: &str = "airdrop-status-badge";
pub const KEY_AIRDROP_SEND_STAGED: &str = "airdrop-send-staged";
/// Right-column interactive File Tray drop-target key.
pub const KEY_SHELF_SLOT: &str = "slot-shelf";
pub const KEY_SHELF_HEADER: &str = "shelf-header";
pub const KEY_SHELF_EMPTY: &str = "shelf-empty";
pub const KEY_SHELF_GRID: &str = "shelf-grid";
pub const KEY_SHELF_DROP_BADGE: &str = "shelf-drop-badge";
pub const KEY_SHELF_SHARE_ALL: &str = "shelf-share-all";
pub const KEY_SHELF_PAGE_PREV: &str = "shelf-page-prev";
pub const KEY_SHELF_PAGE_NEXT: &str = "shelf-page-next";

pub fn shelf_item_key(id: &str) -> String {
    format!("shelf-item-{id}")
}

pub fn shelf_thumb_key(id: &str) -> String {
    format!("shelf-thumb-{id}")
}

fn srgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: srgb_decode(f32::from(r) / 255.0),
        g: srgb_decode(f32::from(g) / 255.0),
        b: srgb_decode(f32::from(b) / 255.0),
        a: 1.0,
    }
}

fn drop_accent() -> Color {
    // macOS System Blue (#0A84FF)
    srgb(10, 132, 255)
}

fn category_visual(category: ShelfFileCategory) -> (&'static Icon, Color) {
    match category {
        ShelfFileCategory::Folder => (&icons::FILE_FOLDER_ICON, srgb(64, 156, 255)),
        ShelfFileCategory::Image => (&icons::FILE_IMAGE_ICON, srgb(48, 209, 88)),
        ShelfFileCategory::Document => (&icons::FILE_DOC_ICON, srgb(255, 159, 10)),
        ShelfFileCategory::Audio => (&icons::FILE_AUDIO_ICON, srgb(255, 55, 95)),
        ShelfFileCategory::Video => (&icons::FILE_VIDEO_ICON, srgb(191, 90, 242)),
        ShelfFileCategory::Archive => (&icons::FILE_ARCHIVE_ICON, srgb(172, 142, 104)),
        ShelfFileCategory::Code => (&icons::FILE_CODE_ICON, srgb(100, 210, 255)),
        ShelfFileCategory::Other => (&icons::FILE_GENERIC_ICON, srgb(174, 174, 178)),
    }
}

/// Renders the two-column expanded Shelf tab (`AirDrop` drop zone on left, interactive `File Tray` on right).
pub fn view(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let share = state.machine().share();

    let airdrop_slot = memo(
        KEY_AIRDROP_SLOT,
        (share.revision(), shelf.items().len()),
        || build_airdrop_slot(state),
    );
    let tray_slot = memo(
        KEY_SHELF_SLOT,
        (shelf.revision(), share.is_drop_hovered()),
        || build_file_tray(state),
    );

    row()
        .key(KEY_NOTCH_CONTENT)
        .w_full()
        .grow(1.0)
        .gap(12.0)
        .transition(Transition::none())
        .child(airdrop_slot)
        .child(tray_slot)
}

fn build_airdrop_slot(state: &NotchShellState) -> El {
    let share = state.machine().share();
    let staged_count = state.machine().shelf().items().len();
    let drop_hovered = share.is_drop_hovered();
    let active = share.active();
    let last_outcome = share.last_outcome();
    let accent = drop_accent();

    let (fill_color, border_width, border_color, dashed) = if drop_hovered {
        (accent.alpha(0.16), 1.5, accent.alpha(0.84), true)
    } else if active.is_some() {
        (accent.alpha(0.13), 1.5, accent.alpha(0.68), false)
    } else {
        (
            Color::WHITE.alpha(0.04),
            1.0,
            Color::WHITE.alpha(0.08),
            true,
        )
    };

    let (badge_fill, badge_border, glyph_color) = if drop_hovered {
        (
            accent.alpha(0.28),
            accent.alpha(0.55),
            Color::WHITE.alpha(0.98),
        )
    } else if active.is_some() {
        (
            accent.alpha(0.26),
            accent.alpha(0.48),
            Color::WHITE.alpha(0.98),
        )
    } else {
        (accent.alpha(0.14), accent.alpha(0.24), accent.alpha(0.95))
    };

    let headline = match active {
        Some(sess) if sess.target == ShareTarget::SystemShare => "Share",
        _ => "AirDrop",
    };

    let status_el = if drop_hovered {
        el().key(KEY_AIRDROP_DROP_BADGE)
            .px(7.0)
            .py(1.5)
            .radius(5.0)
            .fill(accent.alpha(0.30))
            .transition(Transition::none())
            .child(
                text("Release to AirDrop")
                    .font(TextStyle::new(9.0, 600.0))
                    .color(Color::WHITE.alpha(0.96))
                    .single_line(),
            )
    } else if let Some(sess) = active {
        let label = match sess.target {
            ShareTarget::AirDrop => "Sharing via AirDrop…",
            ShareTarget::SystemShare => "Share sheet open",
        };
        el().key(KEY_AIRDROP_STATUS_BADGE)
            .px(7.0)
            .py(1.5)
            .radius(5.0)
            .fill(accent.alpha(0.28))
            .border(1.0, accent.alpha(0.42))
            .transition(Transition::none())
            .child(
                text(label)
                    .font(TextStyle::new(8.5, 600.0))
                    .color(Color::WHITE.alpha(0.96))
                    .single_line(),
            )
    } else if let Some(outcome) = last_outcome {
        match outcome {
            ShareOutcome::Completed { target, .. } => {
                let emerald = srgb(48, 209, 88);
                let label = match target {
                    ShareTarget::AirDrop => "Sent via AirDrop",
                    ShareTarget::SystemShare => "Shared",
                };
                el().key(KEY_AIRDROP_STATUS_BADGE)
                    .px(7.0)
                    .py(1.5)
                    .radius(5.0)
                    .fill(emerald.alpha(0.20))
                    .border(1.0, emerald.alpha(0.38))
                    .transition(Transition::none())
                    .child(
                        text(label)
                            .font(TextStyle::new(8.5, 600.0))
                            .color(Color::WHITE.alpha(0.95))
                            .single_line(),
                    )
            }
            ShareOutcome::Failed { reason, .. } => {
                let amber = srgb(255, 159, 10);
                el().key(KEY_AIRDROP_STATUS_BADGE)
                    .max_w(134.0)
                    .px(7.0)
                    .py(1.5)
                    .radius(5.0)
                    .fill(amber.alpha(0.22))
                    .border(1.0, amber.alpha(0.40))
                    .transition(Transition::none())
                    .child(
                        text(reason)
                            .font(TextStyle::new(8.5, 600.0))
                            .color(Color::WHITE.alpha(0.94))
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
            .py(1.5)
            .radius(5.0)
            .fill(accent.alpha(0.18))
            .border(1.0, accent.alpha(0.32))
            .transition(Transition::none())
            .child(
                text(label)
                    .font(TextStyle::new(9.0, 600.0))
                    .color(Color::WHITE.alpha(0.92))
                    .single_line(),
            )
    } else {
        text("Drop to share nearby")
            .font(TextStyle::new(9.5, 400.0))
            .color(Color::WHITE.alpha(0.45))
            .align(Align::Center)
            .truncate()
    };

    let mut slot = col()
        .w(154.0)
        .h_full()
        .px(10.0)
        .py(10.0)
        .radius(14.0)
        .continuous_corners()
        .fill(fill_color)
        .border(border_width, border_color)
        .transition(Transition::none())
        .center()
        .gap(5.0)
        .on_drop_hover(|s: &mut NotchShellState, hovering, tx| {
            s.dispatch(PlatformEvent::AirDropDropHoverChanged { hovering }, tx);
        })
        .on_drop_files(|s: &mut NotchShellState, paths, tx| {
            s.dispatch(
                PlatformEvent::AirDropFilesDropped {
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
                .child(icon(&icons::AIRDROP_ICON, 17.0).color(glyph_color)),
        )
        .child(
            text(headline)
                .font(TextStyle::new(12.0, 600.0))
                .color(Color::WHITE.alpha(if drop_hovered || active.is_some() {
                    0.98
                } else {
                    0.90
                }))
                .single_line(),
        )
        .child(status_el);

    if dashed {
        let (dash, gap) = if drop_hovered { (5.0, 3.0) } else { (4.0, 3.0) };
        slot = slot.border_dash(dash, gap);
    }

    if staged_count > 0 && active.is_none() {
        slot = slot
            .hover(accent.alpha(0.10))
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
    let airdrop_hovered = state.machine().share().is_drop_hovered();
    let highlighted = shelf.is_drop_highlighted() && !airdrop_hovered;
    let accent = drop_accent();

    let fill_color = if highlighted {
        accent.alpha(0.14)
    } else {
        Color::WHITE.alpha(0.045)
    };
    let border_color = if highlighted {
        accent.alpha(0.78)
    } else {
        Color::WHITE.alpha(0.08)
    };
    let border_width = if highlighted { 1.5 } else { 1.0 };

    let header = tray_header(
        shelf.items().len(),
        shelf.page(),
        shelf.page_count(),
        highlighted,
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
        .border(border_width, border_color)
        .transition(Transition::none())
        .on_drop_hover(|s: &mut NotchShellState, hovering, tx| {
            s.dispatch(PlatformEvent::ShelfDropHoverChanged { hovering }, tx);
        })
        .on_drop_files(|s: &mut NotchShellState, paths, tx| {
            s.dispatch(
                PlatformEvent::ShelfFilesDropped {
                    paths: paths.to_vec(),
                },
                tx,
            );
        })
        .child(header)
        .child(body);

    if highlighted {
        tray = tray.border_dash(5.0, 3.0);
    }

    tray
}

fn tray_header(total_items: usize, page: usize, page_count: usize, highlighted: bool) -> El {
    let accent = drop_accent();

    let mut header = row()
        .key(KEY_SHELF_HEADER)
        .w_full()
        .h(14.0)
        .items_center()
        .gap(6.0)
        .child(
            text("FILE SHELF")
                .font(TextStyle::new(9.5, 700.0))
                .color(if highlighted {
                    accent.alpha(0.95)
                } else {
                    Color::WHITE.alpha(0.46)
                })
                .single_line(),
        );

    if highlighted {
        header = header.child(
            el().key(KEY_SHELF_DROP_BADGE)
                .px(6.0)
                .py(1.0)
                .radius(4.0)
                .fill(accent.alpha(0.26))
                .transition(Transition::none())
                .child(
                    text("Release to stage")
                        .font(TextStyle::new(9.0, 600.0))
                        .color(Color::WHITE.alpha(0.95))
                        .single_line(),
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
            .radius(4.0)
            .center()
            .child(
                icon(&icons::CHEVRON_LEFT_ICON, 9.0).color(Color::WHITE.alpha(if can_prev {
                    0.80
                } else {
                    0.22
                })),
            );
        if can_prev {
            prev_btn = prev_btn
                .fill(Color::WHITE.alpha(0.08))
                .hover(Color::WHITE.alpha(0.16))
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: prev_page }, tx);
                });
        }

        let mut next_btn = el()
            .key(KEY_SHELF_PAGE_NEXT)
            .size(16.0, 14.0)
            .radius(4.0)
            .center()
            .child(
                icon(&icons::CHEVRON_RIGHT_ICON, 9.0).color(Color::WHITE.alpha(if can_next {
                    0.80
                } else {
                    0.22
                })),
            );
        if can_next {
            next_btn = next_btn
                .fill(Color::WHITE.alpha(0.08))
                .hover(Color::WHITE.alpha(0.16))
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut NotchShellState, tx| {
                    s.dispatch(PlatformEvent::SetShelfPage { page: next_page }, tx);
                });
        }

        header = header
            .child(
                text(format!("{}/{}", page + 1, page_count))
                    .font(TextStyle::new(9.0, 500.0))
                    .color(Color::WHITE.alpha(0.45))
                    .single_line(),
            )
            .child(prev_btn)
            .child(next_btn);
    }

    if total_items > 0 {
        header = header.child(
            el().key(KEY_SHELF_SHARE_ALL)
                .size(18.0, 14.0)
                .radius(4.0)
                .fill(Color::WHITE.alpha(0.08))
                .hover(accent.alpha(0.26))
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
                .child(icon(&icons::SHARE_ICON, 10.0).color(Color::WHITE.alpha(0.84))),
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
            .font(TextStyle::new(9.5, 500.0))
            .color(Color::WHITE.alpha(0.44))
            .single_line()
            .transition(Transition::none()),
    )
}

fn empty_tray_body(highlighted: bool) -> El {
    let accent = drop_accent();
    let icon_color = if highlighted {
        accent.alpha(0.98)
    } else {
        Color::WHITE.alpha(0.55)
    };
    let headline = if highlighted {
        "Drop files here to stage"
    } else {
        "Drop files to keep handy"
    };
    let subline = if highlighted {
        "Deduplicated & saved with security-scoped bookmarks"
    } else {
        "Drag out to any app • Right-click to share or reveal"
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
                    accent.alpha(0.22)
                } else {
                    Color::WHITE.alpha(0.06)
                })
                .center()
                .child(icon(&icons::SHELF_DROP_ICON, 16.0).color(icon_color)),
        )
        .child(
            text(headline)
                .font(TextStyle::new(11.5, 600.0))
                .color(Color::WHITE.alpha(if highlighted { 0.98 } else { 0.80 }))
                .single_line(),
        )
        .child(
            text(subline)
                .font(TextStyle::new(9.5, 400.0))
                .color(Color::WHITE.alpha(if highlighted { 0.72 } else { 0.42 }))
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
    let (cat_icon, cat_color) = category_visual(item.category);
    let preview = if let Some(pixels) = state.shelf_pixels(&item.id) {
        el().key(shelf_thumb_key(&item.id))
            .size(38.0, 38.0)
            .pixels_fit(pixels, SurfaceFit::Fit)
    } else {
        el().size(38.0, 38.0)
            .radius(8.0)
            .continuous_corners()
            .fill(cat_color.alpha(0.15))
            .border(1.0, cat_color.alpha(0.26))
            .center()
            .child(icon(cat_icon, 19.0).color(cat_color.alpha(0.95)))
    };

    let drag_id = item.id.clone();
    let menu_id = item.id.clone();

    col()
        .key(shelf_item_key(&item.id))
        .w(88.0)
        .h_full()
        .px(6.0)
        .py(5.0)
        .radius(10.0)
        .continuous_corners()
        .fill(Color::WHITE.alpha(0.055))
        .hover(Color::WHITE.alpha(0.11))
        .border(1.0, Color::WHITE.alpha(0.09))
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
                .font(TextStyle::new(10.0, 500.0))
                .color(Color::WHITE.alpha(0.92))
                .w_full()
                .align(Align::Center)
                .truncate(),
        )
        .child(
            text(item.subtitle_label())
                .font(TextStyle::new(8.5, 500.0))
                .color(Color::WHITE.alpha(0.45))
                .single_line(),
        )
}
