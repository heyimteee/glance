//! Expanded Shelf tab: one quiet top action row (AirDrop, count, paging, Send) above a
//! clean full-width list of files and text snippets. Rows are separated by 1 px rules; a dashed
//! 1 px outline marks the list as a drop target instead of a rounded card.
//!
//! Native drag-out (files as file URLs, text as plain text), System Share, AirDrop, right-click
//! context menus, selection/transient paste highlight and auto-close fencing are preserved. The
//! view strictly avoids rounded/corner clips, blur passes and opacity transitions so Rune never
//! allocates per-frame `Rgba16Float` offscreen layers during spring motion.

use glance_core::drop::{DropLayout, DropZone};
use glance_core::platform::PlatformEvent;
use glance_core::share::{ShareAnchor, ShareOutcome, ShareTarget};
use glance_core::shelf::{ShelfEntry, ShelfFileCategory, ThumbnailImage};
use rune::{
    Align, Color, Cursor, DragImage, DragItem, El, Icon, PopupItem, PopupMenu, SurfaceFit,
    Transition, col, el, memo, row, spacer, text,
};

use crate::notch_shell::{KEY_NOTCH_CONTENT, NotchShellState};
use crate::{icons, theme};

/// Top action row AirDrop drop-target & quick-send key.
pub const KEY_AIRDROP_SLOT: &str = "slot-airdrop";
pub const KEY_AIRDROP_DROP_BADGE: &str = "airdrop-drop-badge";
pub const KEY_AIRDROP_DROP_ERROR: &str = "airdrop-drop-error";
pub const KEY_AIRDROP_STATUS_BADGE: &str = "airdrop-status-badge";
pub const KEY_AIRDROP_SEND_STAGED: &str = "airdrop-send-staged";
/// Full-width File Shelf list drop-target key.
pub const KEY_SHELF_SLOT: &str = "slot-shelf";
pub const KEY_SHELF_HEADER: &str = "shelf-header";
pub const KEY_SHELF_EMPTY: &str = "shelf-empty";
pub const KEY_SHELF_GRID: &str = "shelf-grid";
pub const KEY_SHELF_DROP_BADGE: &str = "shelf-drop-badge";
pub const KEY_SHELF_DROP_ERROR: &str = "shelf-drop-error";
pub const KEY_SHELF_SHARE_ALL: &str = "shelf-share-all";
pub const KEY_SHELF_PAGE_PREV: &str = "shelf-page-prev";
pub const KEY_SHELF_PAGE_NEXT: &str = "shelf-page-next";

const ACTION_ROW_HEIGHT: f32 = DropLayout::SHELF_ACTION_HEIGHT;
const ITEM_ROW_HEIGHT: f32 = 22.0;

/// Hairline accent for the currently selected Shelf row.
const SELECTED_ROW_ACCENT_ALPHA: f32 = 0.45;
/// Stronger hairline accent for rows staged by the latest paste (cleared on selection).
const HIGHLIGHTED_ROW_ACCENT_ALPHA: f32 = 0.72;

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

/// Builds the native drag payload for one Shelf entry.
///
/// Files keep the real `public.file-url` + `public.url` representations (with the bounded
/// thumbnail preview when available). Rune's drag pasteboard adds the bare path as the plain
/// text fallback for targets that cannot take a file URL; `DragItem::text` is deliberately not
/// set here, so a file-aware app never receives a path string instead of the file. Drags are
/// copy-only: the original Shelf entry and the file on disk are never moved or deleted.
///
/// Text snippets drag as plain text and never carry a path or generate a thumbnail.
pub fn shelf_drag_item(entry: &ShelfEntry, thumbnail: Option<&ThumbnailImage>) -> Option<DragItem> {
    match entry {
        ShelfEntry::File(file) => {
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

/// Renders the expanded Shelf tab: top action row plus a full-width cardless file list.
pub fn view(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let share = state.machine().share();
    let drop_revision = state.machine().drop().revision();
    let motion = state.motion_spec();

    let action_row = memo(
        KEY_SHELF_HEADER,
        (
            share.revision(),
            shelf.file_count(),
            shelf.text_count(),
            shelf.page(),
            drop_revision,
            motion.speed(),
        ),
        || build_action_row(state),
    );
    let list = memo(
        KEY_SHELF_SLOT,
        (shelf.revision(), drop_revision, motion.speed()),
        || build_file_list(state),
    );

    col()
        .key(KEY_NOTCH_CONTENT)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(DropLayout::SHELF_ACTION_GAP)
        .transition(Transition::none())
        .child(action_row)
        .child(list)
}

fn build_action_row(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let share = state.machine().share();
    let highlighted = state.machine().drop().is_shelf_highlighted();
    let rejection = state
        .machine()
        .drop()
        .rejection()
        .filter(|rejection| rejection.zone() == DropZone::Shelf);

    let files = shelf.file_count();
    let texts = shelf.text_count();
    let count_label = match (files, texts) {
        (0, 0) => String::from("Empty"),
        (1, 0) => String::from("1 file"),
        (n, 0) => format!("{n} files"),
        (0, 1) => String::from("1 text"),
        (0, n) => format!("{n} texts"),
        (files, texts) => format!("{} items", files + texts),
    };

    let mut header = row()
        .w_full()
        .h(ACTION_ROW_HEIGHT)
        .items_center()
        .gap(8.0)
        .child(
            text("SHELF")
                .font(theme::body(8.0, 600.0).tracking(0.7))
                .color(if highlighted {
                    theme::notch::accent()
                } else {
                    theme::notch::ink_tertiary()
                })
                .single_line(),
        )
        .child(
            text(count_label)
                .key("shelf-count")
                .font(theme::number(9.5, 500.0))
                .color(theme::notch::ink_tertiary())
                .single_line()
                .transition(Transition::none()),
        );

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
                        .font(theme::body(8.5, 600.0))
                        .color(theme::notch::accent())
                        .single_line(),
                ),
        );
    }

    if let Some(rejection) = rejection {
        header = header.child(
            el().key(KEY_SHELF_DROP_ERROR)
                .max_w(230.0)
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .fill(theme::notch::status_sand().alpha(0.10))
                .transition(Transition::none())
                .child(
                    text(rejection.message())
                        .font(theme::body(8.5, 500.0))
                        .color(theme::notch::status_sand())
                        .truncate(),
                ),
        );
    }

    header = header.child(spacer().key("shelf-header-spacer"));

    if shelf.page_count() > 1 {
        let page = shelf.page();
        let page_count = shelf.page_count();
        let can_prev = page > 0;
        let can_next = page + 1 < page_count;
        let prev_page = page.saturating_sub(1);
        let next_page = (page + 1).min(page_count.saturating_sub(1));

        let mut prev_btn = el()
            .key(KEY_SHELF_PAGE_PREV)
            .size(15.0, 18.0)
            .radius(3.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_LEFT_ICON,
                9.0,
                if can_prev {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary().alpha(0.35)
                },
            ));
        if can_prev {
            prev_btn =
                prev_btn
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut NotchShellState, tx| {
                        s.dispatch(PlatformEvent::SetShelfPage { page: prev_page }, tx);
                    });
        }

        let mut next_btn = el()
            .key(KEY_SHELF_PAGE_NEXT)
            .size(15.0, 18.0)
            .radius(3.0)
            .center()
            .child(icons::icon(
                &icons::CHEVRON_RIGHT_ICON,
                9.0,
                if can_next {
                    theme::notch::ink_secondary()
                } else {
                    theme::notch::ink_tertiary().alpha(0.35)
                },
            ));
        if can_next {
            next_btn =
                next_btn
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

    header = header.child(airdrop_action(state, share));

    if shelf.file_count() > 0 {
        header = header.child(
            el().key(KEY_SHELF_SHARE_ALL)
                .size(18.0, 18.0)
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

fn airdrop_action(state: &NotchShellState, share: &glance_core::share::ShareState) -> El {
    // Text snippets have no file representation to AirDrop/share; only files count here.
    let staged_count = state.machine().shelf().file_count();
    let drop_hovered = state.machine().drop().is_airdrop_highlighted();
    let active = share.active();
    let last_outcome = share.last_outcome();
    let rejection = state
        .machine()
        .drop()
        .rejection()
        .filter(|rejection| rejection.zone() == DropZone::AirDrop);
    let accent = theme::notch::accent();

    let (key, label, color) = if drop_hovered {
        (
            Some(KEY_AIRDROP_DROP_BADGE),
            String::from("Release to AirDrop"),
            accent,
        )
    } else if let Some(sess) = active {
        let label = match sess.target {
            ShareTarget::AirDrop => String::from("Sharing…"),
            ShareTarget::SystemShare => String::from("Share sheet"),
        };
        (Some(KEY_AIRDROP_STATUS_BADGE), label, accent)
    } else if let Some(rejection) = rejection {
        (
            Some(KEY_AIRDROP_DROP_ERROR),
            rejection.message().to_string(),
            theme::notch::status_sand(),
        )
    } else if let Some(outcome) = last_outcome {
        match outcome {
            ShareOutcome::Completed { target, .. } => {
                let label = match target {
                    ShareTarget::AirDrop => String::from("Sent"),
                    ShareTarget::SystemShare => String::from("Shared"),
                };
                (
                    Some(KEY_AIRDROP_STATUS_BADGE),
                    label,
                    theme::notch::status_sage(),
                )
            }
            ShareOutcome::Failed { reason, .. } => (
                Some(KEY_AIRDROP_STATUS_BADGE),
                reason.to_string(),
                theme::notch::status_sand(),
            ),
        }
    } else if staged_count > 0 {
        (
            Some(KEY_AIRDROP_SEND_STAGED),
            format!("Send {staged_count}"),
            accent,
        )
    } else {
        (None, String::from("AirDrop"), theme::notch::ink_secondary())
    };

    let mut button = el()
        .key(KEY_AIRDROP_SLOT)
        .label("AirDrop")
        .w(DropLayout::AIRDROP_WIDTH)
        .h(ACTION_ROW_HEIGHT)
        .px(7.0)
        .radius(4.0)
        .fill(if drop_hovered {
            theme::notch::accent_wash(0.10)
        } else {
            Color::TRANSPARENT
        })
        .hover(theme::notch::ink_primary().alpha(0.05))
        .transition(Transition::none())
        .items_center()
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
        });
    if staged_count > 0 && active.is_none() {
        button = button
            .cursor(Cursor::Pointer)
            .press_scale(0.97)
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

    let mut content = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(5.0)
        .child(icons::icon(
            &icons::AIRDROP_ICON,
            12.0,
            if drop_hovered || active.is_some() {
                theme::notch::ink_primary()
            } else {
                color
            },
        ));
    let label_el = text(label)
        .font(theme::body(
            9.0,
            if staged_count > 0 { 600.0 } else { 500.0 },
        ))
        .color(color)
        .w(DropLayout::AIRDROP_WIDTH - 31.0)
        .truncate();
    content = content.child(if let Some(key) = key {
        label_el.key(key).transition(Transition::none())
    } else {
        label_el
    });

    button.child(content)
}

fn build_file_list(state: &NotchShellState) -> El {
    let shelf = state.machine().shelf();
    let highlighted = state.machine().drop().is_shelf_highlighted();
    let motion = state.motion_spec();
    let border = if highlighted {
        theme::notch::accent().alpha(0.55)
    } else {
        theme::notch::ink_primary().alpha(0.12)
    };

    let body = if shelf.is_empty() {
        empty_list_body(highlighted)
    } else {
        populated_list(state, shelf.visible_items())
    };

    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .px(8.0)
        .py(3.5)
        .border(1.0, border)
        .border_dash(4.0, 3.0)
        .fill(if highlighted {
            theme::notch::accent_wash(0.04)
        } else {
            Color::TRANSPARENT
        })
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
        .child(body)
}

fn empty_list_body(highlighted: bool) -> El {
    let icon_color = if highlighted {
        theme::notch::accent()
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

    row()
        .key(KEY_SHELF_EMPTY)
        .w_full()
        .grow(1.0)
        .items_center()
        .justify_start()
        .gap(10.0)
        .transition(Transition::none())
        .child(icons::icon(&icons::SHELF_DROP_ICON, 20.0, icon_color))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(
                    text(headline)
                        .font(theme::body(11.0, 600.0))
                        .color(if highlighted {
                            theme::notch::ink_primary()
                        } else {
                            theme::notch::ink_primary().alpha(0.86)
                        })
                        .single_line(),
                )
                .child(
                    text(subline)
                        .font(theme::body(9.0, 400.0))
                        .color(if highlighted {
                            theme::notch::ink_secondary()
                        } else {
                            theme::notch::ink_tertiary()
                        })
                        .truncate(),
                ),
        )
}

fn populated_list(state: &NotchShellState, items: &[ShelfEntry]) -> El {
    let mut list = col()
        .key(KEY_SHELF_GRID)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(0.0)
        .transition(Transition::none());

    for item in items {
        list = list.child(shelf_item_row(state, item));
    }
    list
}

fn shelf_item_row(state: &NotchShellState, entry: &ShelfEntry) -> El {
    let id = entry.id();
    let category = entry.category();
    let selected = state.machine().shelf().is_selected(id);
    let highlighted = state.machine().shelf().is_highlighted(id);
    let border_color = if highlighted {
        theme::notch::accent().alpha(HIGHLIGHTED_ROW_ACCENT_ALPHA)
    } else if selected {
        theme::notch::accent().alpha(SELECTED_ROW_ACCENT_ALPHA)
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
                    .size(18.0, 18.0)
                    .radius(3.0)
                    .continuous_corners()
                    .pixels_fit(pixels, SurfaceFit::Fit)
            } else {
                el().key(shelf_item_icon_key(id))
                    .size(16.0, 16.0)
                    .child(icons::icon(
                        category_icon(category),
                        16.0,
                        category_tint(category),
                    ))
            }
        }
        ShelfEntry::Text(_) => {
            el().key(shelf_item_icon_key(id))
                .size(16.0, 16.0)
                .child(icons::icon(
                    &icons::TEXT_QUOTE_ICON,
                    16.0,
                    category_tint(category),
                ))
        }
    };

    let drag_id = id.to_owned();
    let menu_id = id.to_owned();
    let select_id = id.to_owned();
    let is_text = entry.is_text();

    row()
        .key(shelf_item_key(id))
        .w_full()
        .h(ITEM_ROW_HEIGHT)
        .items_center()
        .gap(8.0)
        .fill(fill)
        .border_sides([0.0, 0.0, 1.0, 0.0], border_color)
        .hover(theme::notch::ink_primary().alpha(0.04))
        .press_scale(0.99)
        .cursor(Cursor::Grab)
        .transition(Transition::none())
        .on_press_tx(move |s: &mut NotchShellState, tx| {
            s.dispatch(
                PlatformEvent::SelectShelfItem {
                    id: select_id.clone(),
                },
                tx,
            );
        })
        .drag_out(move |s: &NotchShellState| {
            let entry = s.machine().shelf().get(&drag_id)?;
            let thumbnail = s.machine().shelf().thumbnail(&drag_id);
            shelf_drag_item(entry, thumbnail)
        })
        .on_drag_start(|s: &mut NotchShellState, tx| {
            s.dispatch(PlatformEvent::SetCloseFence { fenced: true }, tx);
        })
        .on_drag_end(|s: &mut NotchShellState, _outcome, tx| {
            s.dispatch(PlatformEvent::SetCloseFence { fenced: false }, tx);
        })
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
        })
        .child(preview)
        .child(
            text(entry.display_name())
                .key(shelf_item_name_key(id))
                .font(theme::body(10.5, 500.0))
                .color(theme::notch::ink_primary())
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            text(entry.subtitle_label())
                .key(shelf_item_detail_key(id))
                .font(theme::body(9.0, 400.0))
                .color(theme::notch::ink_tertiary())
                .align(Align::End)
                .single_line(),
        )
}
