use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_core::shelf::{ShelfItem, ThumbnailImage};
use glance_ui::notch_shell::{KEY_NOTCH_CORE, NotchShellState, on_key, poll, view};
use glance_ui::shelf::{
    KEY_AIRDROP_DROP_ERROR, KEY_AIRDROP_SLOT, KEY_SHELF_DROP_ERROR, KEY_SHELF_EMPTY,
    KEY_SHELF_GRID, KEY_SHELF_PAGE_NEXT, KEY_SHELF_PAGE_PREV, KEY_SHELF_SLOT, shelf_item_key,
    shelf_thumb_key,
};
use rune::{Env, Runtime};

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
    assert!(
        airdrop[1] + airdrop[3] <= shelf[1] + 0.5,
        "the AirDrop action {airdrop:?} must sit above the shelf list {shelf:?}"
    );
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

    let id_a = rt.state.machine().shelf().items()[0].id.clone();
    let id_b = rt.state.machine().shelf().items()[1].id.clone();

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
    };
    let (mut rt, commands) = make_runtime(config);

    let item = ShelfItem::from_path("/Users/tester/Desktop/Report.pdf");
    let thumb = ThumbnailImage::try_new(48, 48, vec![0xCC; 48 * 48 * 4]).expect("48x48");
    let item_id = item.id.clone();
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

    let items: Vec<ShelfItem> = (0..6)
        .map(|i| ShelfItem::from_path(format!("/Users/tester/Files/file-{i}.txt")))
        .collect();
    let id_0 = items[0].id.clone();
    let id_4 = items[4].id.clone();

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

#[test]
fn staged_shelf_cards_enable_native_drag_out_and_stale_thumbnails_never_allocate_gpu_pixels() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),
    };
    let (mut rt, _) = make_runtime(config);

    let item = ShelfItem::from_path("/Users/tester/Desktop/Deck.key");
    let item_id = item.id.clone();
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
