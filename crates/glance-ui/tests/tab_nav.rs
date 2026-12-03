//! Ticket #39: the Home/Shelf nav is plain system-face text with a single matched 1 px
//! glacier underline. There is no segmented capsule or chip background.

use std::sync::{Arc, Mutex};

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::PlatformCommand;
use glance_core::shelf::ShelfEntry;
use glance_ui::notch_shell::{KEY_TAB_ACTIVE_UNDERLINE, NotchShellState, on_key, poll, view};
use glance_ui::theme;
use rune::{ElementInfo, Env, Runtime};

const KEY_TAB_HOME: &str = "tab-home";
const KEY_TAB_SHELF: &str = "tab-shelf";
const KEY_HOME_LABEL: &str = "tab-home-label";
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
    let items: Vec<ShelfEntry> = (0..2)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/file-{i}.txt")))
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
fn the_active_underline_flies_to_the_destination_plain_label() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    let (home_rest, home_alpha) = rt
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("the active Now underline must render at rest");
    assert!(
        home_alpha > 0.99,
        "the resting underline must be fully opaque"
    );
    {
        let els = rt.elements();
        let underline = live(&els, KEY_TAB_ACTIVE_UNDERLINE);
        assert_eq!(underline.fill, theme::notch::accent());
        assert!((underline.rect[3] - 1.0).abs() < 0.6, "1 px rule");
        assert!(is_descendant_of(&els, underline, KEY_TAB_HOME));
        assert_eq!(
            count_key(&els, "tab-active-capsule"),
            0,
            "the segmented capsule is gone"
        );
        assert_eq!(count_text(&els, "Now"), 1);
        assert_eq!(count_text(&els, "Shelf"), 1);
        assert_eq!(live(&els, KEY_SHELF_COUNT).text.as_deref(), Some("2"));
    }

    // Learn the Shelf slot once, then return Now so the flight below starts from Now.
    click_key(&mut rt, KEY_TAB_SHELF);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    let (shelf_rest, _) = rt
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("the active Shelf underline must render at rest");
    assert!(shelf_rest[0] > home_rest[0] + 8.0);

    click_key(&mut rt, KEY_TAB_HOME);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);
    let (home_again, _) = rt
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("the Now underline must settle back on its slot");
    rect_approx(home_again, home_rest, 0.5);

    // Fly Now -> Shelf and inspect every frame of the underline flight.
    click_key(&mut rt, KEY_TAB_SHELF);
    let mut previous_x: Option<f32> = None;
    for frame in 0..48 {
        assert_eq!(
            rt.state.machine().active_tab(),
            NotchTab::Shelf,
            "frame {frame}: the destination tab must be active for the whole flight"
        );

        let (underline, alpha) = rt
            .presented(KEY_TAB_ACTIVE_UNDERLINE)
            .unwrap_or_else(|| panic!("frame {frame}: the destination underline must exist"));
        assert!(
            alpha > 0.99,
            "frame {frame}: the flying underline must stay opaque, got {alpha}"
        );

        let els = rt.elements();
        let underline_el = live(&els, KEY_TAB_ACTIVE_UNDERLINE);
        let label = live(&els, KEY_SHELF_LABEL);
        assert!(
            is_descendant_of(&els, underline_el, KEY_TAB_SHELF),
            "frame {frame}: the matched underline must belong to the destination slot"
        );
        assert_eq!(
            label.text.as_deref(),
            Some("Shelf"),
            "frame {frame}: the destination label must be painted"
        );
        assert_eq!(
            count_key(&els, KEY_TAB_ACTIVE_UNDERLINE),
            1,
            "frame {frame}: exactly one underline may paint"
        );
        assert_eq!(
            count_key(&els, "tab-active-pill-bg"),
            0,
            "frame {frame}: the old sibling pill is removed"
        );
        assert!(
            els.iter().all(|e| e.blur == 0.0),
            "frame {frame}: the underline flight must not allocate an offscreen blur layer"
        );

        if let Some(previous) = previous_x {
            assert!(
                underline[0] + 0.25 >= previous,
                "frame {frame}: the underline must travel toward the destination without \
                 jumping backwards: previous_x={previous}, x={}",
                underline[0]
            );
        }
        if frame == 0 {
            assert!(
                (underline[0] - home_rest[0]).abs() <= 8.0,
                "frame 0: the underline must take off from the Now slot: now_x={}, underline={underline:?}",
                home_rest[0]
            );
        }
        assert!(
            underline[0] <= shelf_rest[0] + 0.5,
            "frame {frame}: the underline must not overshoot the destination slot: \
             underline={underline:?}, shelf_x={}",
            shelf_rest[0]
        );
        previous_x = Some(underline[0]);

        if frame < 47 {
            rt.frame(1.0 / 120.0);
        }
    }

    let (landed, _) = rt
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("the flying underline must land");
    rect_approx(landed, shelf_rest, 0.5);

    let els = rt.elements();
    assert_eq!(
        live(&els, KEY_HOME_LABEL).text.as_deref(),
        Some("Now"),
        "the inactive tab keeps its plain label"
    );
    assert_eq!(count_text(&els, "Now"), 1);
    assert_eq!(count_text(&els, "Shelf"), 1);
    assert_eq!(count_key(&els, "tab-active-capsule"), 0);
}

// REG-132: see docs/regressions.md
#[test]
fn only_the_active_tab_draws_the_underline_and_slots_stay_plain() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    {
        let els = rt.elements();
        let underline = live(&els, KEY_TAB_ACTIVE_UNDERLINE);
        assert!(
            is_descendant_of(&els, underline, KEY_TAB_HOME),
            "the underline must sit in the active Now slot"
        );
        assert!(
            live(&els, KEY_TAB_HOME).fill.a < 0.01 && live(&els, KEY_TAB_SHELF).fill.a < 0.01,
            "the nav slots themselves draw no background"
        );
        assert_eq!(
            count_key(&els, "tab-active-capsule"),
            0,
            "no capsule is drawn"
        );
        assert_eq!(count_text(&els, "Now"), 1);
        assert_eq!(count_text(&els, "Shelf"), 1);
        assert_eq!(live(&els, KEY_SHELF_COUNT).text.as_deref(), Some("2"));
        assert!(live(&els, KEY_TAB_SHELF).rect[3] > 0.0);
        assert_eq!(live(&els, KEY_SHELF_LABEL).text.as_deref(), Some("Shelf"));
        assert_eq!(live(&els, KEY_HOME_LABEL).text.as_deref(), Some("Now"));
    }

    click_key(&mut rt, KEY_TAB_SHELF);
    step_seconds(&mut rt, 0.4);

    let els = rt.elements();
    let underline = live(&els, KEY_TAB_ACTIVE_UNDERLINE);
    assert!(
        is_descendant_of(&els, underline, KEY_TAB_SHELF),
        "the single underline must move to the active Shelf slot"
    );
    assert!(
        live(&els, KEY_TAB_HOME).fill.a < 0.01,
        "the now-inactive Now tab must draw no capsule"
    );
    assert_eq!(live(&els, KEY_SHELF_COUNT).text.as_deref(), Some("2"));
    assert_eq!(
        live(&els, KEY_HOME_LABEL).text.as_deref(),
        Some("Now"),
        "the inactive Now tab remains legible as a plain label"
    );
}

#[test]
fn switching_tabs_after_the_grow_entrance_still_carries_the_underline() {
    // Enter through the ticketed #31 two-frame grow presentation rather than a scene
    // override, so the nav fix cannot regress the entrance path.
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
        let underline = live(&els, KEY_TAB_ACTIVE_UNDERLINE);
        let label = live(&els, KEY_SHELF_LABEL);
        assert!(
            is_descendant_of(&els, underline, KEY_TAB_SHELF),
            "frame {frame}: the matched underline must belong to the destination slot"
        );
        assert_eq!(label.text.as_deref(), Some("Shelf"), "frame {frame}");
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

// REG-132: see docs/regressions.md
#[test]
fn rapid_tab_switching_always_keeps_exactly_one_underline_and_label() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    step_seconds(&mut rt, 0.2);

    for switch in 0..6 {
        let destination = if switch % 2 == 0 {
            (KEY_TAB_SHELF, "Shelf")
        } else {
            (KEY_TAB_HOME, "Now")
        };
        click_key(&mut rt, destination.0);
        // Interrupt the flight on most switches with the next click.
        for _ in 0..(6 + switch * 3) {
            rt.frame(1.0 / 120.0);
        }
        let els = rt.elements();
        assert_eq!(
            count_key(&els, KEY_TAB_ACTIVE_UNDERLINE),
            1,
            "switch {switch}: exactly one active underline"
        );
        assert_eq!(
            count_text(&els, destination.1),
            1,
            "switch {switch}: exactly one destination label"
        );
        assert!(
            live(&els, KEY_TAB_ACTIVE_UNDERLINE).opacity > 0.99,
            "switch {switch}: the destination underline stays painted mid-flight"
        );
    }
}
