//! Ticket #18: the active Home/Shelf tab is one matched capsule that carries its
//! background, icon, label and count as a single object, so the destination content is
//! never covered by a sibling pill flight.

use std::sync::{Arc, Mutex};

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::PlatformCommand;
use glance_core::shelf::ShelfItem;
use glance_ui::notch_shell::{NotchShellState, on_key, poll, view};
use glance_ui::theme;
use rune::{ElementInfo, Env, Runtime};

const KEY_TAB_HOME: &str = "tab-home";
const KEY_TAB_SHELF: &str = "tab-shelf";
const KEY_ACTIVE_CAPSULE: &str = "tab-active-capsule";
const KEY_HOME_ICON: &str = "tab-home-icon";
const KEY_HOME_LABEL: &str = "tab-home-label";
const KEY_SHELF_ICON: &str = "tab-shelf-icon";
const KEY_SHELF_LABEL: &str = "tab-shelf-label";
const KEY_SHELF_COUNT: &str = "tab-shelf-count";

fn make_runtime(tab: NotchTab) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let mut state =
        NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            .with_command_sink(Arc::new(move |cmd| {
                if let Ok(mut guard) = sink_log.lock() {
                    guard.push(cmd);
                }
            }));
    let items: Vec<ShelfItem> = (0..2)
        .map(|i| ShelfItem::from_path(format!("/Users/tester/Files/file-{i}.txt")))
        .collect();
    state.set_shelf_scene(items, Vec::new());
    state.set_scene_tab(tab);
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
    for _ in 0..steps {
        rt.frame(1.0 / 120.0);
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

fn rect_approx(actual: [f32; 4], expected: [f32; 4], eps: f32) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "rect mismatch at index {i}: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn live<'a>(els: &'a [ElementInfo], key: &str) -> &'a ElementInfo {
    els.iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("expected a live element keyed {key:?}"))
}

fn count_key(els: &[ElementInfo], key: &str) -> usize {
    els.iter()
        .filter(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .count()
}

fn count_text(els: &[ElementInfo], text: &str) -> usize {
    els.iter()
        .filter(|e| e.text.as_deref() == Some(text) && !e.exiting)
        .count()
}

fn is_descendant_of(els: &[ElementInfo], child: &ElementInfo, ancestor_key: &str) -> bool {
    let mut parent = child.parent;
    while let Some(index) = parent {
        let node = &els[index];
        if node.key.as_deref() == Some(ancestor_key) {
            return true;
        }
        parent = node.parent;
    }
    false
}

#[test]
fn the_active_tab_flies_as_one_capsule_carrying_the_destination_icon_and_label() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    let (home_rest, home_alpha) = rt
        .presented(KEY_ACTIVE_CAPSULE)
        .expect("the active Home capsule must render at rest");
    assert!(
        home_alpha > 0.99,
        "the resting capsule must be fully opaque"
    );

    // Learn the Shelf slot once, then return Home so the strip below starts from Home.
    click_key(&mut rt, KEY_TAB_SHELF);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    let (shelf_rest, _) = rt
        .presented(KEY_ACTIVE_CAPSULE)
        .expect("the active Shelf capsule must render at rest");

    click_key(&mut rt, KEY_TAB_HOME);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);
    let (home_again, _) = rt
        .presented(KEY_ACTIVE_CAPSULE)
        .expect("the Home capsule must settle back on its slot");
    rect_approx(home_again, home_rest, 0.5);

    // Fly Home -> Shelf and inspect every frame of the flight.
    click_key(&mut rt, KEY_TAB_SHELF);
    let mut previous_x: Option<f32> = None;
    for frame in 0..48 {
        assert_eq!(
            rt.state.machine().active_tab(),
            NotchTab::Shelf,
            "frame {frame}: the destination tab must be active for the whole flight"
        );

        let (capsule, alpha) = rt
            .presented(KEY_ACTIVE_CAPSULE)
            .unwrap_or_else(|| panic!("frame {frame}: the destination capsule must exist"));
        assert!(
            alpha > 0.99,
            "frame {frame}: the flying capsule must stay opaque, got {alpha}"
        );

        let els = rt.elements();
        let capsule_el = live(&els, KEY_ACTIVE_CAPSULE);
        let icon = live(&els, KEY_SHELF_ICON);
        let label = live(&els, KEY_SHELF_LABEL);
        assert!(
            is_descendant_of(&els, capsule_el, KEY_TAB_SHELF),
            "frame {frame}: the matched capsule must belong to the destination slot"
        );

        assert!(
            icon.opacity > 0.99 && label.opacity > 0.99,
            "frame {frame}: the destination icon/label must be painted, got icon={} label={}",
            icon.opacity,
            label.opacity
        );
        assert_eq!(
            label.text.as_deref(),
            Some("Shelf"),
            "frame {frame}: the capsule must carry the destination label"
        );
        assert!(
            is_descendant_of(&els, icon, KEY_TAB_SHELF),
            "frame {frame}: the destination icon must ride inside the matched capsule"
        );
        assert!(
            is_descendant_of(&els, label, KEY_TAB_SHELF),
            "frame {frame}: the destination label must ride inside the matched capsule"
        );
        assert_eq!(
            count_key(&els, KEY_SHELF_ICON),
            1,
            "frame {frame}: no duplicate active icon may paint underneath"
        );
        assert_eq!(
            count_text(&els, "Shelf"),
            1,
            "frame {frame}: no duplicate active label may paint underneath"
        );
        assert_eq!(
            count_key(&els, "tab-active-pill-bg"),
            0,
            "frame {frame}: the old sibling pill flight is removed"
        );
        assert!(
            els.iter().all(|e| e.blur == 0.0),
            "frame {frame}: the capsule flight must not allocate an offscreen blur layer"
        );

        if let Some(previous) = previous_x {
            assert!(
                capsule[0] + 0.25 >= previous,
                "frame {frame}: the capsule must travel toward the destination without \
                 jumping backwards: previous_x={previous}, x={}",
                capsule[0]
            );
        }
        if frame == 0 {
            assert!(
                (capsule[0] - home_rest[0]).abs() <= 6.0,
                "frame 0: the capsule must take off from the Home slot: home_x={}, capsule={capsule:?}",
                home_rest[0]
            );
        }
        assert!(
            capsule[0] <= shelf_rest[0] + 0.5,
            "frame {frame}: the capsule must not overshoot the destination slot: \
             capsule={capsule:?}, shelf_x={}",
            shelf_rest[0]
        );
        previous_x = Some(capsule[0]);

        if frame < 47 {
            rt.frame(1.0 / 120.0);
        }
    }

    let (landed, _) = rt
        .presented(KEY_ACTIVE_CAPSULE)
        .expect("the flying capsule must land");
    rect_approx(landed, shelf_rest, 0.5);

    let els = rt.elements();
    assert_eq!(
        live(&els, KEY_HOME_LABEL).text.as_deref(),
        Some("Home"),
        "the inactive tab keeps its plain label"
    );
    assert_eq!(count_text(&els, "Home"), 1);
    assert_eq!(count_text(&els, "Shelf"), 1);
}

#[test]
fn only_the_active_tab_draws_the_capsule_and_inactive_tabs_stay_plain() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    {
        let els = rt.elements();
        let capsule = live(&els, KEY_ACTIVE_CAPSULE);
        assert!(
            capsule.fill.a > 0.99,
            "the matched capsule's own box is the background, got {:?}",
            capsule.fill
        );
        assert_eq!(
            capsule.fill,
            theme::notch::surface_raised(),
            "the capsule keeps the black-bezel notch raised-surface token"
        );
        assert!(
            is_descendant_of(&els, capsule, KEY_TAB_HOME),
            "the capsule must sit in the active Home slot"
        );
        assert!(
            live(&els, KEY_TAB_HOME).fill.a < 0.01 && live(&els, KEY_TAB_SHELF).fill.a < 0.01,
            "the tab slots themselves draw no background"
        );
        assert_eq!(capsule.radius, 7.0);
        assert_eq!(
            count_key(&els, "tab-active-pill-bg"),
            0,
            "the sibling pill background is removed"
        );
        assert_eq!(count_text(&els, "Home"), 1);
        assert_eq!(count_text(&els, "Shelf"), 1);
        assert_eq!(
            count_key(&els, KEY_SHELF_COUNT),
            0,
            "inactive tabs render plain icon/label only; the count belongs to the capsule"
        );
        assert_eq!(live(&els, KEY_SHELF_ICON).opacity, 1.0);
        assert_eq!(live(&els, KEY_SHELF_LABEL).text.as_deref(), Some("Shelf"));
    }

    click_key(&mut rt, KEY_TAB_SHELF);
    step_seconds(&mut rt, 0.4);

    let els = rt.elements();
    let capsule = live(&els, KEY_ACTIVE_CAPSULE);
    assert!(
        is_descendant_of(&els, capsule, KEY_TAB_SHELF),
        "the single capsule must move to the active Shelf slot"
    );
    assert!(
        capsule.fill.a > 0.99,
        "the active Shelf capsule must own the background, got {:?}",
        capsule.fill
    );
    assert!(
        live(&els, KEY_TAB_HOME).fill.a < 0.01,
        "the now-inactive Home tab must draw no capsule"
    );

    let count = live(&els, KEY_SHELF_COUNT);
    assert_eq!(count.text.as_deref(), Some("2"));
    assert_eq!(count_key(&els, KEY_SHELF_COUNT), 1);
    assert!(
        is_descendant_of(&els, count, KEY_ACTIVE_CAPSULE),
        "the active count must ride inside the capsule"
    );
    assert_eq!(
        live(&els, KEY_HOME_LABEL).text.as_deref(),
        Some("Home"),
        "the inactive Home tab remains legible as a plain label"
    );
}

#[test]
fn switching_tabs_after_the_grow_entrance_still_carries_the_capsule_content() {
    // Enter through the ticketed #17 two-frame grow presentation rather than a scene
    // override, so the capsule fix cannot regress the entrance path.
    let (mut rt, _) = make_runtime(NotchTab::Home);
    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
    });
    step_seconds(&mut rt, 0.2);
    rt.update(|state, tx| {
        let _ = state.dispatch(glance_core::platform::PlatformEvent::ToggleNotch, tx);
    });
    step_seconds(&mut rt, 0.6);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    click_key(&mut rt, KEY_TAB_SHELF);
    for frame in 0..48 {
        let els = rt.elements();
        let capsule_el = live(&els, KEY_ACTIVE_CAPSULE);
        let icon = live(&els, KEY_SHELF_ICON);
        let label = live(&els, KEY_SHELF_LABEL);
        assert!(
            is_descendant_of(&els, capsule_el, KEY_TAB_SHELF),
            "frame {frame}: the matched capsule must belong to the destination slot"
        );
        assert!(
            icon.opacity > 0.99 && label.opacity > 0.99,
            "frame {frame}: the capsule content must survive the grow entrance path"
        );
        assert_eq!(count_text(&els, "Shelf"), 1, "frame {frame}");
        if frame < 47 {
            rt.frame(1.0 / 120.0);
        }
    }
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    let (silhouette, _) = rt
        .presented(glance_ui::notch_shell::KEY_NOTCH_SILHOUETTE)
        .expect("the shell must stay expanded through the tab switch");
    rect_approx(silhouette, [20.0, 0.0, 640.0, 190.0], 0.6);
}

#[test]
fn rapid_tab_switching_always_keeps_exactly_one_active_icon_and_label() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    for switch in 0..6 {
        let destination = if switch % 2 == 0 {
            (KEY_TAB_SHELF, KEY_SHELF_ICON, "Shelf")
        } else {
            (KEY_TAB_HOME, KEY_HOME_ICON, "Home")
        };
        click_key(&mut rt, destination.0);
        // Interrupt the flight on most switches with the next click.
        for _ in 0..(6 + switch * 3) {
            rt.frame(1.0 / 120.0);
        }
        let els = rt.elements();
        assert_eq!(
            count_key(&els, destination.1),
            1,
            "switch {switch}: exactly one destination icon"
        );
        assert_eq!(
            count_text(&els, destination.2),
            1,
            "switch {switch}: exactly one destination label"
        );
        assert!(
            live(&els, destination.1).opacity > 0.99,
            "switch {switch}: the destination icon stays painted mid-flight"
        );
    }
}
