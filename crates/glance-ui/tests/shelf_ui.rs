use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::{PlatformCommand, PlatformEvent, ShelfClipboardItem};
use glance_core::share::ShareFileSpec;
use glance_core::shelf::{ShelfEntry, ThumbnailImage};
use glance_ui::notch_shell::{KEY_NOTCH_CORE, NotchShellState, on_key, poll, view};
use glance_ui::shelf::{
    KEY_AIRDROP_DROP_ERROR, KEY_AIRDROP_SLOT, KEY_SHELF_DROP_ERROR, KEY_SHELF_EMPTY,
    KEY_SHELF_GRID, KEY_SHELF_HEADER, KEY_SHELF_PAGE_NEXT, KEY_SHELF_PAGE_PREV,
    KEY_SHELF_SELECTION_COUNT, KEY_SHELF_SHARE_ALL, KEY_SHELF_SLOT, ShelfTrayMetrics,
    shelf_drag_item, shelf_drag_item_for_tile, shelf_item_detail_key, shelf_item_icon_key,
    shelf_item_key, shelf_item_name_key, shelf_item_offline_key, shelf_thumb_key,
};
use glance_ui::theme;
use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, Runtime};

fn make_runtime(
    config: NotchConfig,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let mut state = NotchShellState::new(config, NotchGeometry::macbook_pro_default())
        .with_command_sink(Arc::new(move |cmd| {
            if let Ok(mut guard) = sink_log.lock() {
                guard.push(cmd);
            }
        }));
    state.set_scene_tab(NotchTab::Shelf);
    state.set_scene_phase(NotchPhase::ExpandedNotch);

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, commands)
}

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    let dt = 1.0 / 120.0;
    for _ in 0..steps {
        rt.frame(dt);
    }
}

fn click_key(rt: &mut Runtime<NotchShellState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?} to be presented"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 120.0);
}

fn secondary_click_key(rt: &mut Runtime<NotchShellState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?} to be presented"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.secondary_down(cx, cy);
    rt.secondary_up(cx, cy);
    rt.frame(1.0 / 120.0);
}

fn click_key_with_mods(rt: &mut Runtime<NotchShellState>, key: &str, mods: Mods) {
    rt.physical_input(PhysicalInput::Modifiers(mods));
    click_key(rt, key);
    rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
}

fn assert_contained_in(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} rect {child:?} overflows parent {parent:?}"
    );
}

#[test]
fn empty_and_drop_hover_shelf_render_within_bounds_with_zero_blurs() {
    let (mut rt, _) = make_runtime(NotchConfig::default());

    let (core, _) = rt.presented(KEY_NOTCH_CORE).expect("notch core");
    let (airdrop, _) = rt.presented(KEY_AIRDROP_SLOT).expect("airdrop slot");
    let (shelf, _) = rt.presented(KEY_SHELF_SLOT).expect("shelf slot");
    let (empty, _) = rt.presented(KEY_SHELF_EMPTY).expect("empty shelf body");

    assert_contained_in(airdrop, core, KEY_AIRDROP_SLOT);
    assert_contained_in(shelf, core, KEY_SHELF_SLOT);
    assert_contained_in(empty, shelf, KEY_SHELF_EMPTY);
    assert_eq!(airdrop, [57.0, 49.0, 154.0, 125.0]);
    assert_eq!(shelf, [223.0, 49.0, 400.0, 125.0]);
    assert_eq!(airdrop[1], shelf[1], "columns share the content top");
    assert_eq!(airdrop[3], shelf[3], "columns share the content height");
    assert_eq!(shelf[0], airdrop[0] + airdrop[2] + 12.0);
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Drag files over the shelf tray -> highlights drop target cleanly.
    let cx = shelf[0] + shelf[2] * 0.5;
    let cy = shelf[1] + shelf[3] * 0.5;
    rt.drag_files(vec![PathBuf::from("/tmp/example.png")], Some((cx, cy)));
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().drop().is_shelf_highlighted());
    assert!(rt.state.machine().is_expanded());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Leave drag -> clears highlight.
    rt.drag_files_leave();
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().drop().is_shelf_highlighted());

    // The AirDrop column is the left drop zone, not the action row's right edge.
    let cx = airdrop[0] + airdrop[2] * 0.5;
    let cy = airdrop[1] + airdrop[3] * 0.5;
    rt.drag_files(vec![PathBuf::from("/tmp/example.png")], Some((cx, cy)));
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);
    assert!(rt.state.machine().drop().is_airdrop_highlighted());
    assert!(!rt.state.machine().drop().is_shelf_highlighted());
    assert!(
        rt.presented(glance_ui::shelf::KEY_AIRDROP_DROP_BADGE)
            .is_some()
    );
    rt.drag_files_leave();
    rt.frame(1.0 / 120.0);
}

#[test]
fn rejected_payloads_show_a_bounded_message_in_the_destination_zone() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    rt.update(|state, _tx| {
        state.set_drop_rejection_scene(
            glance_core::drop::DropZone::Shelf,
            "Payload too large (max 64.0 MB)",
        );
    });
    rt.frame(1.0 / 120.0);

    let (header, _) = rt.presented("shelf-header").expect("shelf action row");
    let (badge, _) = rt
        .presented(KEY_SHELF_DROP_ERROR)
        .expect("shelf drop error");
    assert_contained_in(badge, header, KEY_SHELF_DROP_ERROR);
    assert!(rt.presented(KEY_AIRDROP_DROP_ERROR).is_none());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let (mut rt, _) = make_runtime(NotchConfig::default());
    rt.update(|state, _tx| {
        state.set_drop_rejection_scene(
            glance_core::drop::DropZone::AirDrop,
            "That image can’t be dropped (unknown image format)",
        );
    });
    rt.frame(1.0 / 120.0);

    let (airdrop, _) = rt.presented(KEY_AIRDROP_SLOT).expect("airdrop slot");
    let (badge, _) = rt
        .presented(KEY_AIRDROP_DROP_ERROR)
        .expect("airdrop drop error");
    assert_contained_in(badge, airdrop, KEY_AIRDROP_DROP_ERROR);
    assert!(rt.presented(KEY_SHELF_DROP_ERROR).is_none());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
}

#[test]
fn dropping_files_stages_cards_mounts_pixels_and_deep_dormant_releases_100_percent_gpu_handles() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(1),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config);

    let (shelf, _) = rt.presented(KEY_SHELF_SLOT).expect("shelf slot");
    let cx = shelf[0] + shelf[2] * 0.5;
    let cy = shelf[1] + shelf[3] * 0.5;

    let path_a = PathBuf::from("/Users/tester/Documents/Spec.pdf");
    let path_b = PathBuf::from("/Users/tester/Pictures/Mockup.png");
    rt.drop_files(vec![path_a.clone(), path_b.clone(), path_a], Some((cx, cy)));
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().is_expanded());
    assert_eq!(rt.state.machine().shelf().items().len(), 2);

    let id_a = rt.state.machine().shelf().items()[0].id().to_string();
    let id_b = rt.state.machine().shelf().items()[1].id().to_string();

    let (grid, _) = rt.presented(KEY_SHELF_GRID).expect("shelf grid");
    let (card_a, _) = rt.presented(&shelf_item_key(&id_a)).expect("card a");
    let (card_b, _) = rt.presented(&shelf_item_key(&id_b)).expect("card b");
    assert_contained_in(grid, shelf, KEY_SHELF_GRID);
    assert_contained_in(card_a, shelf, "card a");
    assert_contained_in(card_b, shelf, "card b");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Deliver thumbnail -> Pixels handle created and mounted in view.
    let epoch = rt.state.machine().shelf().thumbnail_epoch();
    let thumb = ThumbnailImage::try_new(64, 64, vec![0x88; 64 * 64 * 4]).expect("64x64");
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ShelfThumbnailReady {
                id: id_a.clone(),
                epoch,
                thumbnail: thumb,
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.shelf_pixels_len(), 1);
    assert!(rt.presented(&shelf_thumb_key(&id_a)).is_some());

    // Collapse to WarmDormant and expire 1s DeepDormant timeout -> 100% flush of cache & GPU Pixels!
    commands.lock().expect("commands lock").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);

    step_seconds(&mut rt, 1.2);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(rt.state.machine().shelf().thumbnail_cache_bytes(), 0);
    assert_eq!(
        rt.state.shelf_pixels_len(),
        0,
        "DeepDormant TrimEphemeralCaches must release 100% of GPU Pixels handles"
    );
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::TrimEphemeralCaches)
    );
}

#[test]
fn right_click_context_menu_fences_collapse_and_handles_reveal_cancel_and_remove() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config);

    let item = ShelfEntry::from_path("/Users/tester/Desktop/Report.pdf");
    let thumb = ThumbnailImage::try_new(48, 48, vec![0xCC; 48 * 48 * 4]).expect("48x48");
    let item_id = item.id().to_string();
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![item], vec![(item_id.clone(), thumb)]);
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.shelf_pixels_len(), 1);

    // 1. Right-click item -> opens native popup menu & activates close fence.
    secondary_click_key(&mut rt, &shelf_item_key(&item_id));
    assert!(
        rt.state.machine().is_close_fenced(),
        "opening context menu must fence auto-collapse"
    );
    let menu = rt.popup_menu().expect("popup menu must be open");
    assert_eq!(
        menu.find("reveal").map(|i| i.title()),
        Some("Reveal in Finder")
    );
    assert_eq!(menu.find("remove").map(|i| i.title()), Some("Remove"));

    // Move pointer completely outside notch while menu is open -> must NOT collapse!
    rt.pointer_move(5.0, 210.0);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    // Pick "reveal" -> emits RevealShelfItem and releases close fence.
    commands.lock().expect("commands lock").clear();
    rt.resolve_popup(Some("reveal")).expect("resolve reveal");
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());
    assert!(commands.lock().expect("commands lock").iter().any(|c| {
        matches!(
            c,
            PlatformCommand::RevealShelfItem { path, .. }
                if path == &PathBuf::from("/Users/tester/Desktop/Report.pdf")
        )
    }));

    // Keep pointer back inside so notch stays expanded for next menu check.
    let (core, _) = rt.presented(KEY_NOTCH_CORE).expect("core");
    rt.pointer_move(core[0] + core[2] * 0.5, core[1] + core[3] * 0.5);
    rt.frame(1.0 / 120.0);

    // 2. Open menu and cancel -> un-fences cleanly without deleting item.
    secondary_click_key(&mut rt, &shelf_item_key(&item_id));
    assert!(rt.state.machine().is_close_fenced());
    rt.resolve_popup(None).expect("cancel menu");
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());
    assert_eq!(rt.state.machine().shelf().items().len(), 1);

    // 3. Open menu and pick "remove" -> removes item, releases GPU Pixels, saves shelf.
    commands.lock().expect("commands lock").clear();
    secondary_click_key(&mut rt, &shelf_item_key(&item_id));
    rt.resolve_popup(Some("remove")).expect("resolve remove");
    rt.frame(1.0 / 120.0);

    assert!(!rt.state.machine().is_close_fenced());
    assert!(rt.state.machine().shelf().is_empty());
    assert_eq!(rt.state.shelf_pixels_len(), 0);
    assert!(rt.presented(KEY_SHELF_EMPTY).is_some());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|c| matches!(c, PlatformCommand::SaveShelf(items) if items.is_empty()))
    );
}

#[test]
fn tab_switching_and_shelf_pagination_work_cleanly_within_bounds() {
    let (mut rt, _) = make_runtime(NotchConfig::default());

    let items: Vec<ShelfEntry> = (0..6)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/file-{i}.txt")))
        .collect();
    let id_0 = items[0].id().to_string();
    let id_4 = items[4].id().to_string();

    rt.update(|state, _tx| {
        state.set_shelf_scene(items, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let (shelf, _) = rt.presented(KEY_SHELF_SLOT).expect("shelf slot");
    assert!(rt.presented(&shelf_item_key(&id_0)).is_some());
    assert!(rt.presented(&shelf_item_key(&id_4)).is_none());

    // Page forward -> items 4 & 5 appear cleanly contained inside slot-shelf.
    click_key(&mut rt, KEY_SHELF_PAGE_NEXT);
    assert_eq!(rt.state.machine().shelf().page(), 1);
    let (card_4, _) = rt.presented(&shelf_item_key(&id_4)).expect("card 4");
    assert_contained_in(card_4, shelf, "card 4");

    // Page back -> page 0 restored.
    click_key(&mut rt, KEY_SHELF_PAGE_PREV);
    assert_eq!(rt.state.machine().shelf().page(), 0);
    assert!(rt.presented(&shelf_item_key(&id_0)).is_some());

    // Switch to Home and back to Shelf via header tabs.
    click_key(&mut rt, "tab-home");
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);
    assert_eq!(
        rt.presented(KEY_SHELF_SLOT),
        None,
        "calendar={:?}, media={:?}",
        rt.presented("slot-calendar"),
        rt.presented("slot-media")
    );

    click_key(&mut rt, "tab-shelf");
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    assert!(rt.presented(KEY_SHELF_SLOT).is_some());
}

// REG-040: see docs/regressions.md
#[test]
fn four_tiles_per_page_keep_all_sixteen_items_reachable() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let items: Vec<ShelfEntry> = (0..16)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/item-{i:02}.pdf")))
        .collect();
    let ids: Vec<String> = items.iter().map(|item| item.id().to_string()).collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(items, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let (tray, _) = rt.presented(KEY_SHELF_SLOT).expect("shelf tray");
    let (grid, _) = rt.presented(KEY_SHELF_GRID).expect("shelf grid");
    assert_eq!(rt.state.machine().shelf().page_count(), 4);

    for page in 0..4 {
        assert_eq!(rt.state.machine().shelf().page(), page);
        let visible = &ids[page * 4..page * 4 + 4];
        for (index, id) in visible.iter().enumerate() {
            let (tile, _) = rt.presented(&shelf_item_key(id)).expect("visible tile");
            assert_eq!(tile[2], 88.0);
            assert_eq!(tile[0], grid[0] + index as f32 * 96.0);
            assert_contained_in(tile, grid, "tile");
            assert_contained_in(tile, tray, "tile in tray");
        }
        for hidden in &ids[..] {
            if !visible.contains(hidden) {
                assert!(
                    rt.presented(&shelf_item_key(hidden)).is_none(),
                    "page {page} must not lay out item {hidden}"
                );
            }
        }
        if page < 3 {
            click_key(&mut rt, KEY_SHELF_PAGE_NEXT);
        }
    }

    // The last page is the end: an extra click cannot advance past page 4.
    click_key(&mut rt, KEY_SHELF_PAGE_NEXT);
    assert_eq!(rt.state.machine().shelf().page(), 3);

    click_key(&mut rt, KEY_SHELF_PAGE_PREV);
    assert_eq!(rt.state.machine().shelf().page(), 2);
    assert!(rt.presented(&shelf_item_key(&ids[8])).is_some());
    assert!(rt.presented(&shelf_item_key(&ids[12])).is_none());
}

// REG-T95-1: see docs/regressions.md
#[test]
fn an_offline_tile_shows_a_badge_refuses_drag_and_only_offers_remove() {
    let (mut rt, _) = make_runtime(NotchConfig::default());

    let mut item = ShelfEntry::from_path("/Volumes/Ejected/Photo.png");
    item.as_file_mut().expect("file entry").mark_offline();
    let id = item.id().to_string();
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![item], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let (tile, _) = rt
        .presented(&shelf_item_key(&id))
        .expect("offline tile is still rendered");
    let _badge = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_offline_key(&id).as_str()))
        .expect("offline tile shows a badge");
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some("Offline")),
        "the badge text is Offline"
    );
    let (badge_rect, _) = rt
        .presented(&shelf_item_offline_key(&id))
        .expect("presented badge");
    assert_contained_in(badge_rect, tile, "offline badge");

    let card = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_key(&id).as_str()))
        .expect("offline tile element");
    assert!(
        !card.drag_out,
        "an offline tile must not advertise native drag-out"
    );
    assert!(
        shelf_drag_item_for_tile(&rt.state, &id).is_none(),
        "an offline file never builds a drag payload"
    );

    // The context menu keeps Remove and states why the other outbound actions are gone.
    secondary_click_key(&mut rt, &shelf_item_key(&id));
    let menu = rt.popup_menu().expect("offline popup menu");
    assert_eq!(menu.find("remove").map(|item| item.title()), Some("Remove"));
    assert!(menu.find("airdrop").is_none(), "no AirDrop while offline");
    assert!(menu.find("share").is_none(), "no Share while offline");
    assert!(menu.find("reveal").is_none(), "no Reveal while offline");
    assert!(
        menu.find("offline").is_some_and(|item| !item.is_enabled()),
        "the menu explains that the volume is offline"
    );
    rt.resolve_popup(None).expect("cancel offline menu");
    rt.frame(1.0 / 120.0);
}

#[test]
fn staged_shelf_cards_enable_native_drag_out_and_stale_thumbnails_never_allocate_gpu_pixels() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, _) = make_runtime(config);

    let item = ShelfEntry::from_path("/Users/tester/Desktop/Deck.key");
    let item_id = item.id().to_string();
    let item_key = shelf_item_key(&item_id);

    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![item], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    // Every staged shelf item card must advertise native OS drag-out support in Rune.
    let card_el = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(item_key.as_str()))
        .expect("shelf item card element must exist");
    assert!(
        card_el.drag_out,
        "shelf item card must enable Rune El::drag_out for native macOS drag-out"
    );

    // Record pre-DeepDormant epoch, force DeepDormant, re-open Shelf, and deliver a stale thumbnail
    // from the old epoch -> must NOT allocate or retain a GPU Pixels handle!
    let stale_epoch = rt.state.machine().shelf().thumbnail_epoch();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
        let _ = state.dispatch(PlatformEvent::DragEnteredNotch, tx);
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.shelf_pixels_len(), 0);

    let stale_thumb = ThumbnailImage::try_new(48, 48, vec![0xEE; 48 * 48 * 4]).expect("48x48");
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ShelfThumbnailReady {
                id: item_id.clone(),
                epoch: stale_epoch,
                thumbnail: stale_thumb,
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.shelf_pixels_len(),
        0,
        "stale-epoch thumbnail completion must never allocate a GPU Pixels handle"
    );
}

#[test]
fn text_shelf_tiles_show_the_first_line_only_and_drag_as_plain_text() {
    let (mut rt, commands) = make_runtime(NotchConfig::default());

    let entry = ShelfEntry::text("First line\nSecond line").expect("text entry");
    let id = entry.id().to_string();
    let expected_text = entry.text_contents().expect("text").to_owned();
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![entry], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let name = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_name_key(&id).as_str()))
        .expect("text tile name");
    assert_eq!(name.text.as_deref(), Some("First line"));
    let detail = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_detail_key(&id).as_str()))
        .expect("text tile detail");
    assert_eq!(detail.text.as_deref(), Some("22 characters"));
    assert!(
        !rt.elements().iter().any(|el| el
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Second line"))),
        "the full text must never be laid out in a tile"
    );

    assert!(
        rt.presented(&shelf_item_icon_key(&id)).is_some(),
        "text tiles must show a dedicated text glyph"
    );
    assert!(
        rt.presented(&shelf_thumb_key(&id)).is_none(),
        "text tiles must never mount a thumbnail image"
    );
    assert_eq!(rt.state.shelf_pixels_len(), 0);

    let (tile, _) = rt
        .presented(&shelf_item_key(&id))
        .expect("text tile element");
    assert_eq!(tile[2], 88.0, "a text tile keeps the 88 pt tile width");

    let row = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_key(&id).as_str()))
        .expect("text tile");
    assert!(row.drag_out, "text tiles must support native drag-out");

    let drag = shelf_drag_item(
        rt.state.machine().shelf().get(&id).expect("staged text"),
        None,
    )
    .expect("text drag item");
    assert_eq!(drag.plain_text(), Some(expected_text.as_str()));
    assert!(
        drag.paths().is_empty(),
        "text drag must not carry a file URL"
    );

    assert!(
        rt.presented(KEY_SHELF_SHARE_ALL).is_none(),
        "a text-only shelf must not advertise file sharing"
    );

    let file = ShelfEntry::from_path("/Users/tester/Desktop/Notes.txt");
    let file_drag = shelf_drag_item(&file, None).expect("file drag item");
    assert_eq!(
        file_drag.paths(),
        &[PathBuf::from("/Users/tester/Desktop/Notes.txt")]
    );
    assert!(
        file_drag.offers(rune::DragOperation::Copy),
        "a file drag must offer a copy"
    );
    assert!(
        !file_drag.allows_move(),
        "a file drag must never offer to move or delete the original"
    );
    assert_eq!(
        file_drag.plain_text(),
        None,
        "the file drag must keep Rune's automatic path fallback as plain text; \
         setting it explicitly would mask the file URL for text-only targets"
    );

    assert!(
        !commands
            .lock()
            .expect("commands")
            .iter()
            .any(|command| matches!(
                command,
                PlatformCommand::PrepareShelfItem { .. }
                    | PlatformCommand::RequestShelfThumbnail { .. }
            )),
        "rendering a text row must not request file preparation or thumbnails"
    );
}

#[test]
fn mixed_shelf_header_counts_files_and_text_items() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let file = ShelfEntry::from_path("/Users/tester/Desktop/Report.pdf");
    let text = ShelfEntry::text("snippet").expect("text");
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![file, text], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let count = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("shelf-count"))
        .expect("shelf count");
    assert_eq!(count.text.as_deref(), Some("2 items"));
}

#[test]
fn cmd_v_asks_for_a_shelf_pasteboard_read_only_while_the_shelf_has_keys() {
    let (mut rt, commands) = make_runtime(NotchConfig::default());
    let cmd_mods = Mods {
        cmd: true,
        ..Mods::default()
    };

    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('v'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "Cmd+V in the open Shelf must hand the pasteboard read to the platform"
    );

    // Home and a hidden notch are mouse-only: the shortcut belongs to the app underneath.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('v'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "only the Shelf keyboard mode may read the pasteboard"
    );

    rt.update(|state, _tx| state.set_scene_phase(NotchPhase::WarmDormant));
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('v'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "a hidden shelf must not read the pasteboard"
    );

    // Another modifier turns the chord into someone else's shortcut.
    rt.update(|state, _tx| {
        state.set_scene_phase(NotchPhase::ExpandedNotch);
        state.set_scene_tab(NotchTab::Shelf);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('v'),
        mods: Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReadShelfPasteboard),
        "Shift+Cmd+V must not be treated as a Shelf paste"
    );
}

#[test]
fn cmd_c_writes_the_selected_text_or_file_payload_and_ignores_other_chords() {
    let (mut rt, commands) = make_runtime(NotchConfig::default());
    let file = ShelfEntry::from_path("/Users/tester/Desktop/Report.pdf");
    let file_id = file.id().to_string();
    let text = "exact snippet\nsecond line";
    let snippet = ShelfEntry::text(text).expect("text");
    let text_id = snippet.id().to_string();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ShelfItemsLoaded(vec![file, snippet]), tx);
        let _ = state.dispatch(
            PlatformEvent::SelectShelfItem {
                id: text_id.clone(),
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);

    let cmd_mods = Mods {
        cmd: true,
        ..Mods::default()
    };
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        commands.lock().expect("commands lock").as_slice(),
        &[PlatformCommand::WritePasteboardSelection {
            items: vec![ShelfClipboardItem::Text(text.to_string())],
        }],
        "Cmd+C must write the exact selected snippet"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectShelfItem { id: file_id }, tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        commands.lock().expect("commands lock").as_slice(),
        &[PlatformCommand::WritePasteboardSelection {
            items: vec![ShelfClipboardItem::File(ShareFileSpec {
                path: PathBuf::from("/Users/tester/Desktop/Report.pdf"),
                bookmark_b64: None,
            })],
        }],
        "Cmd+C on a file must hand the real file URL to the pasteboard adapter"
    );

    // Shift+Cmd+C is another app's chord.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::SelectShelfItem {
                id: text_id.clone(),
            },
            tx,
        );
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|command| matches!(command, PlatformCommand::WritePasteboardSelection { .. })),
        "Shift+Cmd+C must not copy the Shelf selection"
    );
}

#[test]
fn selecting_a_row_uses_the_monochrome_accent_hairline_and_clears_paste_highlight() {
    let (mut rt, _) = make_runtime(NotchConfig::default());

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ShelfTextsPasted {
                texts: vec!["alpha".into(), "beta".into()],
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);

    let alpha = ShelfEntry::text("alpha").expect("alpha").id().to_string();
    let beta = ShelfEntry::text("beta").expect("beta").id().to_string();
    assert_eq!(
        rt.state.machine().shelf().selected_id(),
        Some(alpha.as_str())
    );
    assert!(rt.state.machine().shelf().is_highlighted(&alpha));
    assert!(rt.state.machine().shelf().is_highlighted(&beta));

    let border = |rt: &Runtime<NotchShellState>, id: &str| {
        rt.elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some(shelf_item_key(id).as_str()))
            .and_then(|el| el.border_color)
    };
    assert_eq!(
        border(&rt, &beta),
        Some(theme::notch::accent().alpha(theme::notch::TILE_HIGHLIGHTED_BORDER_ALPHA)),
        "newly pasted rows use the stronger accent hairline"
    );

    click_key(&mut rt, &shelf_item_key(&beta));
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_id(),
        Some(beta.as_str())
    );
    assert!(
        !rt.state.machine().shelf().is_highlighted(&alpha),
        "selecting a row clears the transient paste highlight"
    );
    assert_eq!(
        border(&rt, &beta),
        Some(theme::notch::accent().alpha(theme::notch::TILE_SELECTED_BORDER_ALPHA)),
        "the selected row settles to the quiet accent hairline"
    );
    assert_eq!(
        border(&rt, &alpha),
        Some(theme::notch::hairline()),
        "unselected rows fall back to the neutral hairline"
    );
}

#[test]
fn cmd_and_shift_clicks_build_an_ordered_selection_and_show_the_count() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let entries: Vec<ShelfEntry> = ["A", "B", "C", "D"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_string()).collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(entries, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let border = |rt: &Runtime<NotchShellState>, id: &str| {
        rt.elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some(shelf_item_key(id).as_str()))
            .and_then(|el| el.border_color)
    };

    click_key(&mut rt, &shelf_item_key(&ids[0]));
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().shelf().selected_ids(), [ids[0].clone()]);
    assert!(
        rt.presented(KEY_SHELF_SELECTION_COUNT).is_none(),
        "a single selection keeps the plain shelf count"
    );

    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[2]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[2].clone()],
        "Cmd-click toggles the clicked tile into the ordered selection"
    );
    let count = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(KEY_SHELF_SELECTION_COUNT))
        .expect("a multi-selection shows its count");
    assert_eq!(count.text.as_deref(), Some("2 selected"));
    assert_eq!(
        border(&rt, &ids[0]),
        Some(theme::notch::accent().alpha(theme::notch::TILE_SELECTED_BORDER_ALPHA)),
        "every selected tile keeps the selected hairline"
    );
    assert_eq!(
        border(&rt, &ids[2]),
        Some(theme::notch::accent().alpha(theme::notch::TILE_SELECTED_BORDER_ALPHA))
    );
    assert_eq!(
        border(&rt, &ids[1]),
        Some(theme::notch::hairline()),
        "unselected tiles stay neutral"
    );

    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[1]),
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[1].clone(), ids[2].clone()],
        "Shift-click extends from the Cmd-click anchor instead of accumulating"
    );
    assert_eq!(
        rt.state.machine().shelf().selected_id(),
        Some(ids[1].as_str())
    );
    assert_eq!(
        border(&rt, &ids[0]),
        Some(theme::notch::hairline()),
        "the range replaces the previous selection"
    );

    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[1]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().shelf().selected_ids(), [ids[2].clone()]);
    assert!(
        rt.presented(KEY_SHELF_SELECTION_COUNT).is_none(),
        "the count disappears when one tile is left selected"
    );

    click_key(&mut rt, &shelf_item_key(&ids[3]));
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[3].clone()],
        "a plain click replaces the whole selection"
    );
}

#[test]
fn multi_drag_carries_every_selected_file_and_an_unselected_tile_only_itself() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let entries: Vec<ShelfEntry> = ["A", "B", "C"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_string()).collect();
    let paths: Vec<PathBuf> = entries
        .iter()
        .map(|entry| entry.path().expect("file path").to_path_buf())
        .collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(entries, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    click_key(&mut rt, &shelf_item_key(&ids[0]));
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[1]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[1].clone()]
    );

    // Dragging a selected tile carries the whole selection, in visual order.
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[0]).expect("multi drag item");
    assert_eq!(drag.paths(), &[paths[0].clone(), paths[1].clone()]);
    assert!(
        drag.offers(rune::DragOperation::Copy),
        "a multi-file drag is copy-only"
    );
    assert!(
        !drag.allows_move(),
        "a multi-file drag must never offer to move or delete the originals"
    );
    assert_eq!(
        drag.plain_text(),
        None,
        "files must drag as file URLs, not a joined path string"
    );

    // An unselected tile's press selects just it before its drag starts, so its payload is
    // only that tile even while another multi-selection exists.
    click_key(&mut rt, &shelf_item_key(&ids[2]));
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[2].clone()],
        "an unselected tile press replaces the previous multi-selection"
    );
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[2]).expect("single drag item");
    assert_eq!(drag.paths(), &[paths[2].clone()]);

    // The payload rule also holds for a tile outside a live multi-selection: it drags only
    // itself rather than the unrelated selected files.
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[0]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[2].clone()]
    );
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[1]).expect("unselected drag item");
    assert_eq!(drag.paths(), &[paths[1].clone()]);
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[0]).expect("selected drag item");
    assert_eq!(drag.paths(), &[paths[0].clone(), paths[2].clone()]);
}

#[test]
fn backspace_and_forward_delete_remove_the_selection_once_and_ignore_key_repeat() {
    let (mut rt, commands) = make_runtime(NotchConfig::default());
    let entries: Vec<ShelfEntry> = ["A", "B", "C"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_string()).collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(entries, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    click_key(&mut rt, &shelf_item_key(&ids[0]));
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[2]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[2].clone()]
    );

    let save_count = |commands: &Arc<Mutex<Vec<PlatformCommand>>>| {
        commands
            .lock()
            .expect("commands lock")
            .iter()
            .filter(|command| matches!(command, PlatformCommand::SaveShelf(_)))
            .count()
    };

    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Backspace,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state
            .machine()
            .shelf()
            .items()
            .iter()
            .map(ShelfEntry::id)
            .collect::<Vec<_>>(),
        [ids[1].as_str()],
        "⌫ removes every selected tile in one pass"
    );
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[1].clone()],
        "the neighbouring tile becomes selected"
    );
    assert_eq!(
        save_count(&commands),
        1,
        "the whole removal persists with exactly one save"
    );

    // The OS auto-repeat of a held ⌫ must not remove the next tile.
    commands.lock().expect("commands lock").clear();
    rt.repeat_key(KeyEvent {
        key: Key::Backspace,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        save_count(&commands),
        0,
        "a repeated ⌫ must not save or remove another entry"
    );
    assert_eq!(rt.state.machine().shelf().items().len(), 1);

    // ⌦ (forward delete) removes the remaining selection too.
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert!(rt.state.machine().shelf().is_empty());
    assert_eq!(save_count(&commands), 1);

    // Home and a hidden notch are mouse-only: their keys belong to the app underneath.
    let extra: Vec<ShelfEntry> = ["D", "E"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    rt.update(|state, tx| {
        state.set_shelf_scene(extra, Vec::new());
        let first = state.machine().shelf().items()[0].id().to_string();
        let _ = state.dispatch(PlatformEvent::SelectShelfItem { id: first }, tx);
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Backspace,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().shelf().items().len(), 2);
    assert_eq!(save_count(&commands), 0, "Home must not delete Shelf items");

    rt.update(|state, _tx| {
        state.set_scene_tab(NotchTab::Shelf);
        state.set_scene_phase(NotchPhase::WarmDormant);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().shelf().items().len(), 2);
    assert_eq!(
        save_count(&commands),
        0,
        "a hidden Shelf must not delete items"
    );

    // A modifier turns Delete into another app's chord.
    rt.update(|state, _tx| {
        state.set_scene_phase(NotchPhase::ExpandedNotch);
        state.set_scene_tab(NotchTab::Shelf);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Backspace,
        mods: Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().shelf().items().len(), 2);
    assert_eq!(
        save_count(&commands),
        0,
        "Cmd+⌫ must not remove Shelf items"
    );
}

static OUTGOING_SEQ: AtomicU64 = AtomicU64::new(0);

#[test]
fn tray_tiles_render_from_the_same_metrics_the_press_hit_test_uses() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let entries: Vec<ShelfEntry> = ["A", "B", "C", "D"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_string()).collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(entries, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let (tray, _) = rt.presented(KEY_SHELF_SLOT).expect("shelf tray");
    let metrics = ShelfTrayMetrics::STANDARD;
    let pitch = metrics.tile_width + metrics.tile_gap;
    for (column, id) in ids.iter().enumerate() {
        let (tile, _) = rt
            .presented(&shelf_item_key(id))
            .unwrap_or_else(|| panic!("tile {column} must be presented"));
        let expected_x = tray[0] + metrics.pad_x + column as f32 * pitch;
        let expected_y = tray[1] + metrics.pad_y + metrics.header_height + metrics.section_gap;
        assert!(
            (tile[0] - expected_x).abs() < 0.5,
            "tile {column} x must come from the tray metrics: tile={tile:?} expected_x={expected_x}"
        );
        assert!((tile[1] - expected_y).abs() < 0.5);
        assert!((tile[2] - metrics.tile_width).abs() < 0.5);
        assert!(
            (tile[3] - metrics.grid_height(tray[3])).abs() < 0.5,
            "tile height uses the shared grid height: tile={tile:?} tray={tray:?}"
        );

        // The same metric call the window-wide press observer uses maps the tile centre back
        // to this column, so a mouse-down selects exactly the tile under the pointer.
        let local_x = metrics.pad_x + column as f32 * pitch + metrics.tile_width * 0.5;
        let local_y = metrics.pad_y + metrics.header_height + metrics.section_gap + 1.0;
        assert_eq!(
            metrics.tile_index_at(local_x, local_y, tray[3]),
            Some(column)
        );
    }
    // The inter-tile gap and the header are not tiles.
    let gap_x = metrics.pad_x + metrics.tile_width + metrics.tile_gap * 0.5;
    let body_y = metrics.pad_y + metrics.header_height + metrics.section_gap + 1.0;
    assert_eq!(metrics.tile_index_at(gap_x, body_y, tray[3]), None);
    assert_eq!(
        metrics.tile_index_at(metrics.pad_x + 1.0, metrics.pad_y + 1.0, tray[3]),
        None,
        "the count/paging header is not part of the tile grid"
    );
}

// REG-045: see docs/regressions.md
#[test]
fn releasing_a_plain_press_on_a_selected_tile_collapses_the_selection_but_dragging_keeps_it() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let entries: Vec<ShelfEntry> = ["A", "B", "C"]
        .into_iter()
        .map(|name| ShelfEntry::from_path(format!("/Users/tester/Desktop/{name}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_string()).collect();
    let paths: Vec<PathBuf> = entries
        .iter()
        .map(|entry| entry.path().expect("file path").to_path_buf())
        .collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(entries, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    click_key(&mut rt, &shelf_item_key(&ids[0]));
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[1]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[1].clone()]
    );

    // Mouse-down on a tile that is already selected keeps the whole selection, so a drag that
    // starts from it can carry every selected file.
    let (rect, _) = rt.presented(&shelf_item_key(&ids[0])).expect("tile A");
    let (x, y) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[1].clone()],
        "pressing a selected tile must not collapse the selection before a drag"
    );
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[0]).expect("drag payload");
    assert_eq!(
        drag.paths(),
        &[paths[0].clone(), paths[1].clone()],
        "a held press on a selected tile still drags the whole selection"
    );

    // Releasing the same press without dragging is a plain click: collapse to that tile.
    rt.pointer_up(x, y);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone()],
        "a plain click released without dragging collapses to the clicked tile"
    );

    // Pressing an unselected tile still selects just it on mouse-down, before any release, so
    // the following drag can only carry that tile.
    let (rect, _) = rt.presented(&shelf_item_key(&ids[2])).expect("tile C");
    let (x, y) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[2].clone()],
        "mouse-down on an unselected tile selects it immediately"
    );
    let drag = shelf_drag_item_for_tile(&rt.state, &ids[2]).expect("single drag payload");
    assert_eq!(drag.paths(), &[paths[2].clone()]);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[2].clone()],
        "releasing the press keeps the single selection"
    );

    // A press on the tray header or in the gap between tiles must not select an unrelated
    // tile: only a press actually inside a tile starts the drag-on-down selection.
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 120.0);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().shelf().selected_ids(), [ids[2].clone()]);
    let (header, _) = rt.presented(KEY_SHELF_HEADER).expect("tray header");
    let (hx, hy) = (header[0] + header[2] * 0.5, header[1] + header[3] * 0.5);
    rt.pointer_move(hx, hy);
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 120.0);
    rt.pointer_up(hx, hy);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[2].clone()],
        "a header press must not select a tile"
    );
    click_key(&mut rt, &shelf_item_key(&ids[0]));
    let (rect_b, _) = rt.presented(&shelf_item_key(&ids[1])).expect("tile B");
    let (rect_c, _) = rt.presented(&shelf_item_key(&ids[2])).expect("tile C");
    let (gx, gy) = (
        rect_b[0] + rect_b[2] + (rect_c[0] - rect_b[0] - rect_b[2]) * 0.5,
        rect_b[1] + rect_b[3] * 0.5,
    );
    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.frame(1.0 / 120.0);
    rt.pointer_up(gx, gy);
    rt.frame(1.0 / 120.0);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone()],
        "a press in the inter-tile gap must not select a tile"
    );

    // Cmd/Shift clicks still toggle and extend on release, not on mouse-down.
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[2]),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[0].clone(), ids[2].clone()]
    );
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&ids[1]),
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().shelf().selected_ids(),
        [ids[1].clone(), ids[2].clone()],
        "Shift-click extends from the Cmd-click anchor"
    );
}

#[test]
fn multi_drag_uses_the_friendly_outgoing_path_for_a_pasted_image() {
    let dir = std::env::temp_dir().join(format!(
        "glance-ui-outgoing-{}-{}",
        std::process::id(),
        OUTGOING_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create outgoing temp dir");
    let stored = dir.join("content-hash.png");
    let friendly = dir.join("Pasted Image.png");
    let other = dir.join("Report.pdf");
    fs::write(&stored, b"png").expect("write stored image");
    fs::write(&friendly, b"png").expect("write friendly hard-link stand-in");
    fs::write(&other, b"pdf").expect("write other file");

    let mut image = ShelfEntry::from_path(&stored);
    let file = image.as_file_mut().expect("image file entry");
    file.display_name_override = Some("Pasted Image.png".into());
    file.export_path = Some(friendly.clone());
    let image_id = image.id().to_string();
    let other_entry = ShelfEntry::from_path(&other);
    let other_id = other_entry.id().to_string();

    let (mut rt, _) = make_runtime(NotchConfig::default());
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![image, other_entry], Vec::new());
    });
    rt.frame(1.0 / 120.0);
    click_key(&mut rt, &shelf_item_key(&image_id));
    click_key_with_mods(
        &mut rt,
        &shelf_item_key(&other_id),
        Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    );
    step_seconds(&mut rt, 0.4);

    let drag = shelf_drag_item_for_tile(&rt.state, &image_id).expect("multi drag item");
    assert_eq!(
        drag.paths(),
        &[friendly, other],
        "a multi drag exposes the friendly hard link, not the cache hash"
    );

    fs::remove_dir_all(&dir).expect("clean outgoing temp dir");
}

#[test]
fn space_opens_the_native_preview_only_in_the_shelf_keyboard_mode() {
    let (mut rt, commands) = make_runtime(NotchConfig::default());
    let file = ShelfEntry::from_path("/Users/tester/Desktop/Report.pdf");
    let text = "Remember to ship the Quick Look preview";
    let snippet = ShelfEntry::text(text).expect("text");
    let text_id = snippet.id().to_string();
    rt.update(|state, tx| {
        state.set_shelf_scene(vec![file, snippet.clone()], Vec::new());
        let _ = state.dispatch(
            PlatformEvent::SelectShelfItem {
                id: text_id.clone(),
            },
            tx,
        );
    });

    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::PreviewShelfItems {
                entries: vec![snippet.clone()]
            }),
        "Space on the selected Shelf entry must open the native Quick Look preview"
    );

    // A modifier turns Space into someone else's shortcut.
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|command| matches!(command, PlatformCommand::PreviewShelfItems { .. })),
        "Shift+Space must not open Quick Look"
    );

    // Home is mouse-only, even with a live selection.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectShelfItem { id: text_id }, tx);
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|command| matches!(command, PlatformCommand::PreviewShelfItems { .. })),
        "Home must never open Quick Look"
    );

    // Nor does a hidden notch.
    rt.update(|state, _tx| {
        state.set_scene_tab(NotchTab::Shelf);
        state.set_scene_phase(NotchPhase::WarmDormant);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|command| matches!(command, PlatformCommand::PreviewShelfItems { .. })),
        "a hidden notch must not open Quick Look"
    );
}

#[test]
fn a_pasted_image_drags_from_its_friendly_export_link() {
    let dir =
        std::env::temp_dir().join(format!("glance-shelf-image-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create export dir");
    let export = dir.join("Screenshot.png");
    std::fs::write(&export, b"image bytes").expect("write export link stand-in");

    let mut entry = ShelfEntry::from_path(
        "/Users/tester/Library/Application Support/Glance/Drop Cache/\
         Pasted Image 0123456789abcdef.png",
    );
    if let Some(file) = entry.as_file_mut() {
        file.display_name_override = Some(String::from("Screenshot"));
        file.export_path = Some(export.clone());
    }

    let drag = shelf_drag_item(&entry, None).expect("image drag item");
    assert_eq!(drag.paths(), std::slice::from_ref(&export));
    assert!(
        !drag.paths()[0]
            .to_string_lossy()
            .contains("0123456789abcdef"),
        "the outbound drag must not expose the content hash"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_pasted_image_tile_shows_the_human_title_not_the_cache_hash() {
    let (mut rt, _) = make_runtime(NotchConfig::default());
    let mut entry = ShelfEntry::from_path(
        "/Users/tester/Library/Application Support/Glance/Drop Cache/\
         Pasted Image 0123456789abcdef.png",
    );
    if let Some(file) = entry.as_file_mut() {
        file.display_name_override = Some(String::from("Screenshot"));
    }
    let id = entry.id().to_string();

    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![entry], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let title = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(shelf_item_name_key(&id).as_str()))
        .expect("image card title");
    assert_eq!(title.text.as_deref(), Some("Screenshot"));
    assert!(
        !title
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("0123456789abcdef"),
        "the tile title must never show the content hash"
    );
}
