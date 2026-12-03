use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_core::share::ShareTarget;
use glance_core::shelf::ShelfEntry;
use glance_ui::notch_shell::{KEY_NOTCH_CORE, NotchShellState, on_key, poll, view};
use glance_ui::shelf::{
    KEY_AIRDROP_DROP_BADGE, KEY_AIRDROP_SEND_STAGED, KEY_AIRDROP_SLOT, KEY_AIRDROP_STATUS_BADGE,
    KEY_SHELF_SHARE_ALL, shelf_item_key,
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
fn airdrop_zone_drop_starts_a_fenced_share_without_staging() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config);

    let (core, _) = rt.presented(KEY_NOTCH_CORE).expect("notch core");
    let (airdrop, _) = rt.presented(KEY_AIRDROP_SLOT).expect("airdrop slot");
    assert_contained_in(airdrop, core, KEY_AIRDROP_SLOT);

    // 1. Drag files over AirDrop zone -> only AirDrop highlights, with zero blurs.
    let cx = airdrop[0] + airdrop[2] * 0.5;
    let cy = airdrop[1] + airdrop[3] * 0.5;
    let dropped_path = PathBuf::from("/Users/tester/Desktop/PitchDeck.pdf");
    rt.drag_files(vec![dropped_path.clone()], Some((cx, cy)));
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().drop().is_airdrop_highlighted());
    assert!(!rt.state.machine().drop().is_shelf_highlighted());
    let (drop_badge, _) = rt
        .presented(KEY_AIRDROP_DROP_BADGE)
        .expect("airdrop drop badge should render on hover");
    assert_contained_in(drop_badge, airdrop, KEY_AIRDROP_DROP_BADGE);
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // 2. Drop on the AirDrop zone starts the native share and never stages the file.
    commands.lock().expect("commands lock").clear();
    rt.drop_files(vec![dropped_path.clone()], Some((cx, cy)));
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);

    assert!(
        rt.state.machine().shelf().is_empty(),
        "dropping onto AirDrop must NOT stage files onto the Shelf"
    );
    assert!(rt.state.machine().share().is_active());
    assert!(rt.state.machine().is_close_fenced());
    assert!(
        !rt.state.machine().drop().is_airdrop_highlighted(),
        "the drop clears the highlight as the share begins"
    );
    let (status_badge, _) = rt
        .presented(KEY_AIRDROP_STATUS_BADGE)
        .expect("active AirDrop status badge must render after a drop");
    assert_contained_in(status_badge, airdrop, KEY_AIRDROP_STATUS_BADGE);
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let dropped_session_id = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::AirDrop,
                items,
                anchor: Some(anchor),
            } if items.len() == 1 && items[0].path == dropped_path => {
                assert!(
                    glance_core::drop::DropLayout::default()
                        .airdrop
                        .contains(anchor.x, anchor.y),
                    "dropped share must anchor inside the AirDrop zone"
                );
                Some(*session_id)
            }
            _ => None,
        })
        .expect("AirDrop-zone drop must emit ShareItems { target: AirDrop, anchor }");
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .iter()
            .any(|c| matches!(
                c,
                PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
            )),
        "AirDrop drops must never stage Shelf items"
    );

    // 3. Pointer moves away outside notch while AirDrop is active -> MUST NOT collapse!
    rt.pointer_move(4.0, 200.0);
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::ExpandedNotch,
        "close fence must keep notch expanded while the dropped share is active"
    );

    // 4. Completion clears the fence; normal leave-delay collapse resumes.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ShareCompleted {
                session_id: dropped_session_id,
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());
    assert!(
        rt.presented(KEY_AIRDROP_STATUS_BADGE).is_some(),
        "completion keeps the 'Sent via AirDrop' outcome visible in the zone"
    );
    step_seconds(&mut rt, 0.25);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::WarmDormant,
        "after the dropped AirDrop share completes, the notch resumes normal collapse"
    );

    // 5. Quick AirDrop of a staged item still fences auto-collapse until completion.
    let (mut rt, commands) = make_runtime(config);
    let staged = ShelfEntry::from_path("/Users/tester/Desktop/PitchDeck.pdf");
    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![staged], Vec::new());
    });
    rt.frame(1.0 / 120.0);
    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_AIRDROP_SEND_STAGED);
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().share().is_active());
    assert!(rt.state.machine().is_close_fenced());
    let (status_badge, _) = rt
        .presented(KEY_AIRDROP_STATUS_BADGE)
        .expect("active sharing status badge must render");
    assert_contained_in(status_badge, airdrop, KEY_AIRDROP_STATUS_BADGE);
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    let session_id = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::AirDrop,
                items,
                ..
            } if items.len() == 1 => Some(*session_id),
            _ => None,
        })
        .expect("quick AirDrop must emit ShareItems { target: AirDrop }");

    // 6. Pointer moves away outside notch while AirDrop is active -> MUST NOT collapse!
    rt.pointer_move(4.0, 200.0);
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::ExpandedNotch,
        "close fence must keep notch expanded while AirDrop is active"
    );

    // 7. AirDrop completes -> clears fence and auto-collapses cleanly after leave_delay!
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ShareCompleted { session_id }, tx);
    });
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());

    step_seconds(&mut rt, 0.25);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::WarmDormant,
        "after AirDrop completes with pointer outside, notch must resume normal collapse"
    );
}

#[test]
fn airdrop_drop_while_warm_expands_then_shares_through_the_ui_layer() {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(
        NotchConfig {
            hover_delay: Duration::from_millis(100),
            leave_delay: Duration::from_millis(120),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        NotchGeometry::macbook_pro_default(),
    )
    .with_command_sink(Arc::new(move |cmd| {
        if let Ok(mut guard) = sink_log.lock() {
            guard.push(cmd);
        }
    }));
    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);

    let dropped = PathBuf::from("/Users/tester/Desktop/WarmDrop.png");
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::DropFilesDropped {
                zone: glance_core::drop::DropZone::AirDrop,
                paths: vec![dropped.clone()],
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);

    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    assert!(rt.state.machine().shelf().is_empty());
    assert!(rt.state.machine().share().is_active());

    let commands = commands.lock().expect("commands lock");
    let resize = commands
        .iter()
        .position(|c| matches!(c, PlatformCommand::ResizeOverlay { .. }))
        .expect("warm drop must expand the overlay");
    let show = commands
        .iter()
        .position(|c| *c == PlatformCommand::ShowOverlay)
        .expect("warm drop must show the overlay");
    let share = commands
        .iter()
        .position(|c| matches!(c, PlatformCommand::ShareItems { .. }))
        .expect("warm drop must start the share once expanded");
    assert!(
        resize < show && show < share,
        "warm AirDrop drop must expand before sharing: {commands:?}"
    );
    assert!(
        !commands.iter().any(|c| matches!(
            c,
            PlatformCommand::SaveShelf(_) | PlatformCommand::PrepareShelfItem { .. }
        )),
        "warm AirDrop drop must not stage Shelf items"
    );
}

#[test]
fn shelf_context_menu_and_quick_actions_invoke_airdrop_and_system_share_with_bookmarks() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::from_millis(120),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config);

    let mut item = ShelfEntry::from_path("/Users/tester/Documents/Contract.pdf");
    item.as_file_mut().expect("file").bookmark_b64 = Some("Ym0tY29udHJhY3Q=".into());
    let item_id = item.id().to_string();

    rt.update(|state, _tx| {
        state.set_shelf_scene(vec![item], Vec::new());
    });
    rt.frame(1.0 / 120.0);

    // 1. Right-click card -> native PopupMenu includes AirDrop and Share… above Reveal/Remove.
    secondary_click_key(&mut rt, &shelf_item_key(&item_id));
    let menu = rt.popup_menu().expect("popup menu open");
    assert_eq!(menu.find("airdrop").map(|i| i.title()), Some("AirDrop"));
    assert_eq!(menu.find("share").map(|i| i.title()), Some("Share…"));
    assert_eq!(
        menu.find("reveal").map(|i| i.title()),
        Some("Reveal in Finder")
    );
    assert_eq!(menu.find("remove").map(|i| i.title()), Some("Remove"));

    // Move pointer away and pick "airdrop" -> fence MUST stay held continuously!
    rt.pointer_move(4.0, 200.0);
    commands.lock().expect("commands lock").clear();
    rt.resolve_popup(Some("airdrop")).expect("pick airdrop");
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().is_close_fenced());
    let s1 = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::AirDrop,
                items,
                anchor: Some(_),
            } if items.len() == 1
                && items[0].bookmark_b64.as_deref() == Some("Ym0tY29udHJhY3Q=") =>
            {
                Some(*session_id)
            }
            _ => None,
        })
        .expect("context menu AirDrop must emit ShareItems with bookmark and anchor");

    step_seconds(&mut rt, 0.35);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    // Cancel AirDrop while moving pointer back inside so notch stays open for next check.
    let (core, _) = rt.presented(KEY_NOTCH_CORE).expect("core");
    rt.pointer_move(core[0] + core[2] * 0.5, core[1] + core[3] * 0.5);
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ShareCancelled { session_id: s1 }, tx);
    });
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());

    // 2. Right-click card and pick "share" -> emits ShareItems { target: SystemShare }.
    commands.lock().expect("commands lock").clear();
    secondary_click_key(&mut rt, &shelf_item_key(&item_id));
    rt.resolve_popup(Some("share")).expect("pick share");
    rt.frame(1.0 / 120.0);

    let s2 = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::SystemShare,
                items,
                anchor: Some(_),
            } if items.len() == 1
                && items[0].bookmark_b64.as_deref() == Some("Ym0tY29udHJhY3Q=") =>
            {
                Some(*session_id)
            }
            _ => None,
        })
        .expect("context menu Share… must emit ShareItems { target: SystemShare }");

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ShareCancelled { session_id: s2 }, tx);
    });
    rt.frame(1.0 / 120.0);

    // 3. Clicking AirDrop zone when shelf has staged items triggers quick AirDrop of staged items!
    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_AIRDROP_SLOT);
    let s3 = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::AirDrop,
                items,
                ..
            } if items.len() == 1 => Some(*session_id),
            _ => None,
        })
        .expect("clicking AirDrop slot with staged items must trigger quick AirDrop");
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ShareCompleted { session_id: s3 }, tx);
    });
    rt.frame(1.0 / 120.0);

    // 4. Clicking quick-share button in Shelf header triggers SystemShare for staged items!
    let (header, _) = rt.presented("shelf-header").expect("shelf action row");
    let (share_btn, _) = rt
        .presented(KEY_SHELF_SHARE_ALL)
        .expect("quick-share button should appear when shelf has staged items");
    assert_contained_in(share_btn, header, KEY_SHELF_SHARE_ALL);

    commands.lock().expect("commands lock").clear();
    click_key(&mut rt, KEY_SHELF_SHARE_ALL);
    let s4 = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|c| match c {
            PlatformCommand::ShareItems {
                session_id,
                target: ShareTarget::SystemShare,
                items,
                ..
            } if items.len() == 1 => Some(*session_id),
            _ => None,
        })
        .expect("quick-share button must trigger SystemShare for staged items");
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // 5. ShareFailed shows error feedback pill, clears close fence, and resumes collapse on leave.
    rt.pointer_move(4.0, 200.0);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ShareFailed {
                session_id: s4,
                reason: "Share sheet unavailable".into(),
            },
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_close_fenced());
    assert!(rt.presented(KEY_AIRDROP_STATUS_BADGE).is_some());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    step_seconds(&mut rt, 0.25);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::WarmDormant,
        "after ShareFailed with pointer outside, notch must resume normal collapse"
    );
}
